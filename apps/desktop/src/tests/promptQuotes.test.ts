import { describe, expect, it } from 'vitest';
import {
  composePromptWithQuotes, MAX_FILE_CONTEXT_CHARS, MAX_QUOTE_CHARS, MAX_QUOTE_COMMENT_CHARS,
  QUOTE_CONTEXT_HEADER, type MessageQuote, type QuoteRole,
} from '../lib/messageQuotes';
import { promptQuotePreview } from '../lib/promptQuotes';

const sample = (n: number) => Array.from({ length: n }, (_, i) => 'Source line ' + (i + 1)).join('\n');
function quote(role: QuoteRole, text = sample(24), comment?: string): MessageQuote {
  return { role, text, comment, id: role, turnId: '', messageId: null, detail: 'example.ts:2-25' };
}
const raw = (content: string) => QUOTE_CONTEXT_HEADER + '\n' + content;
const compact = (text: string) => promptQuotePreview(text)?.map(item => item.text).join('');

describe('folded quoted context', () => {
  it('retains code layout in a folded assistant quote without changing adjacent plain text', () => {
    const text = '\tif ready:\n    emit("two  words")\n\treturn\nelse:\n    wait()';
    const source = composePromptWithQuotes('Next', [{ ...quote('assistant', text, 'Note'), layout: 'code' }]);
    expect(compact(source)).toBe(raw('> [Assistant] \tif ready:\n>     emit("two  words")\n> \treturn\n\nNote\n\nNext'));
    expect(promptQuotePreview(source.replace('[Assistant]', '[User]'))).toBeNull();
    expect(promptQuotePreview(source.replace('> \treturn', 'unmarked text'))).toBeNull();
  });

  it.each<QuoteRole>(['user', 'assistant', 'terminal', 'browser', 'file', 'file-comment', 'review', 'review-comment'])(
    'retains the raw %s marker and keeps an unmarked paragraph and request in order', role => {
      const prompt = '   Request text\n\n> This is part of the request.\n';
      const comment = 'A note.\n\nOther lines\nincluding  space.';
      const source = composePromptWithQuotes(prompt, [quote(role, sample(24), comment)]);
      const parts = promptQuotePreview(source)!;
      expect(parts.filter(item => item.kind === 'excerpt')).toHaveLength(1);
      expect(compact(source)).toBe(source.slice(0, source.indexOf('\n> Source line 4')) +
        '\n\n' + comment + '\n\n' + prompt);
    },
  );

  it('keeps exact source paths and ranges in folded quotes without accepting multiline labels', () => {
    const detail = 'src/雪/route  2\u00a0🦊.ts:4-27 (new)';
    const text = composePromptWithQuotes('Next', [{ ...quote('review'), detail }]);
    expect(compact(text)).toBe(raw('> [Review · ' + detail + '] Source line 1\n> Source line 2\n> Source line 3\n\nNext'));
    expect(promptQuotePreview(text.replace(detail, 'split\nlabel'))).toBeNull();
  });

  it('never relabels or drops words around multiple quotes and their unmarked comments', () => {
    const first = 'First comment\n\nAn unmarked paragraph.\n\n> ordinary blockquote';
    const second = 'Second comment' + 'x'.repeat(MAX_QUOTE_COMMENT_CHARS - 14);
    const prompt = '  Third?\n\nFinal words.\n\n';
    const source = composePromptWithQuotes(prompt, [
      quote('assistant', sample(10), first), quote('file', '  code\n\n\n    tail', second),
      quote('terminal', 'short'),
    ]);
    const result = promptQuotePreview(source)!;
    expect(result.filter(part => part.kind === 'plain').map(part => part.text))
      .toEqual([QUOTE_CONTEXT_HEADER + '\n', first, second, prompt]);
    expect(result.filter(part => part.kind === 'gap').every(part => part.text === '\n\n')).toBe(true);
    expect(result.filter(part => part.kind === 'excerpt')).toHaveLength(2);
    expect(result.filter(part => part.kind === 'quote')).toHaveLength(1);
    expect(compact(source)).toContain('> [File · example.ts:2-25]   code\n>\n>');
  });

  it('handles adjacent blocks, an empty prompt and a trailing malformed marker without loss', () => {
    const malformed = '> [Assistant] Other\nnot a quote\n> user words';
    const text = composePromptWithQuotes('', [quote('assistant'), quote('user')]);
    const result = promptQuotePreview(text)!;
    expect(result.map(part => part.kind)).toEqual(['plain', 'excerpt', 'gap', 'excerpt']);
    expect(compact(text + '\n\n' + malformed)).toBe(compact(text) + '\n\n' + malformed);
  });

  it('only shortens complete graphemes in long lines and never searches the unbounded request body', () => {
    const family = '👩‍👩‍👧‍👦';
    const prompt = 'a'.repeat(1_000_000) + '\n\n> [Assistant] ordinary text at the end';
    const source = composePromptWithQuotes(prompt, [quote('assistant', family.repeat(50))]);
    const preview = promptQuotePreview(source)!;
    const content = preview[1]!.text.slice('> [Assistant] '.length);
    expect(content.length).toBeGreaterThan(0);
    expect(content.split(family).join('')).toBe('');
    expect(preview.at(-1)?.text).toBe(prompt);
    expect(compact(source)).toBe(raw('> [Assistant] ' + content + '\n\n' + prompt));
  });

  it('limits canonical parsing and leaves ambiguous, malformed and short text to the usual renderer', () => {
    const later = raw('> [Assistant] ' + sample(10).replaceAll('\n', '\n> '));
    for (const input of [
      'before\n' + later, ' ' + later, later.replace('Assistant', 'Bot'), later.replace('Assistant', 'Assistant · X'),
      later.replace('[Assistant] ', '[Assistant]'), later.replace('> Source line 9', 'unmarked line'),
      later.replaceAll('\n', '\r\n'), raw('> [User] a\n> b\n> c'), raw('> [User] ' + 'X'.repeat(MAX_QUOTE_CHARS + 1)),
      raw('> [File] ' + 'Z'.repeat(MAX_FILE_CONTEXT_CHARS + 1)), raw('> [File] ' + 'z'.repeat(1_000_000)),
      raw('> [File · ' + 'x'.repeat(121) + '] ' + sample(10).replaceAll('\n', '\n> ')),
    ]) expect(promptQuotePreview(input)).toBeNull();
  });

  it('keeps canonical source excerpts bounded even at maximum file sizes with blank lines', () => {
    const full = '\n'.repeat(MAX_FILE_CONTEXT_CHARS - 1) + 'x';
    const request = 'Do this';
    const text = composePromptWithQuotes(request, [quote('file', full), quote('file', full), quote('file', full)]);
    const parts = promptQuotePreview(text)!;
    expect(parts.filter(part => part.kind === 'excerpt')).toHaveLength(3);
    expect(parts.at(-1)?.text).toBe(request);
    expect(compact(text)!.length).toBeLessThan(512);
  });
});
