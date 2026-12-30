// T49: pure Terminal & Review quote helpers on top of the T46 quote pipeline —
// source labels (+ review path detail, unknown fallback), layout-preserving
// normalization for terminal/diff passages, draft builders, cap/dedupe/limit
// shared with transcript quotes, and composed prompt markers.

import { describe, expect, it } from 'vitest';
import {
  MAX_QUOTES,
  MAX_QUOTE_CHARS,
  MAX_QUOTE_DETAIL_CHARS,
  QUOTE_ELLIPSIS,
  addMessageQuote,
  composePromptWithQuotes,
  formatQuoteBlock,
  normalizeQuoteDetail,
  normalizeQuotePassage,
  normalizeQuoteText,
  quoteRoleLabel,
  quoteSourceLabel,
  quoteSourceName,
  reviewQuoteDraft,
  terminalQuoteDraft,
  type MessageQuote,
  type QuoteDraft,
  type QuoteRole,
} from '../lib/messageQuotes';

function quote(id: string, overrides: Partial<MessageQuote> = {}): MessageQuote {
  return {
    id,
    role: 'review',
    text: 'const x = 1;',
    turnId: '',
    messageId: null,
    detail: 'src/app.ts',
    ...overrides,
  };
}

describe('T49 quote source labels + details', () => {
  it('labels Terminal and Review, with the review path after a middle dot', () => {
    expect(quoteRoleLabel('terminal')).toBe('Terminal');
    expect(quoteRoleLabel('review')).toBe('Review');
    expect(quoteSourceName('terminal')).toBe('Terminal');
    expect(quoteSourceName('review')).toBe('Review');
    expect(quoteSourceName('review', 'src/foo.ts')).toBe('Review · src/foo.ts');
    expect(quoteSourceName('terminal', 'zsh')).toBe('Terminal · zsh');
    expect(quoteSourceLabel('terminal')).toBe('Quoted from Terminal');
    expect(quoteSourceLabel('review', 'src/foo.ts')).toBe('Quoted from Review · src/foo.ts');
    // Transcript labels stay exactly as T46 defined them; details are ignored.
    expect(quoteSourceLabel('user')).toBe('Quoted from User');
    expect(quoteSourceLabel('assistant')).toBe('Quoted from Assistant');
    expect(quoteSourceName('assistant', 'src/foo.ts')).toBe('Assistant');
  });

  it('normalizes and caps the detail, dropping blank details', () => {
    expect(normalizeQuoteDetail('  src/foo.ts  ')).toBe('src/foo.ts');
    expect(normalizeQuoteDetail('src/foo\n  bar.ts')).toBe('src/foo bar.ts');
    expect(normalizeQuoteDetail('   ')).toBeUndefined();
    expect(normalizeQuoteDetail(undefined)).toBeUndefined();
    expect(normalizeQuoteDetail(null)).toBeUndefined();
    const longPath = `src/${'deep/'.repeat(80)}file.ts`;
    const capped = normalizeQuoteDetail(longPath) ?? '';
    expect(Array.from(capped)).toHaveLength(MAX_QUOTE_DETAIL_CHARS);
    expect(capped.endsWith(QUOTE_ELLIPSIS)).toBe(true);
    expect(quoteSourceName('review', '   ')).toBe('Review');
    expect(quoteSourceName('review', 'src/a\nb.ts')).toBe('Review · src/a b.ts');
  });

  it('keeps literal file spacing separate from ordinary labels and unsafe whitespace', () => {
    const path = 'src/雪/route  2\u00a0🦊.ts';
    expect(quoteSourceLabel('file', path)).toBe('Quoted from File · ' + path);
    expect(quoteSourceName('terminal', path)).toBe('Terminal · src/雪/route 2 🦊.ts');
    expect(quoteSourceName('browser', path)).toBe('Browser · src/雪/route 2 🦊.ts');
    expect(quoteSourceName('assistant', path)).toBe('Assistant');
    expect(reviewQuoteDraft('line', ' a \t \r\nb\u2028c\u2029d ')?.detail).toBe('a b c d');
    expect(reviewQuoteDraft('line', ' \u00a0 ')?.detail).toBeUndefined();
    const capped = reviewQuoteDraft('line', path + '🦊'.repeat(155))!.detail!;
    expect(Array.from(capped)).toHaveLength(MAX_QUOTE_DETAIL_CHARS);
    expect(capped.startsWith(path) && capped.endsWith('🦊…')).toBe(true);
  });

  it('falls back to Selection for an unknown source instead of guessing a transcript role', () => {
    const unknown = 'wat' as QuoteRole;
    expect(quoteRoleLabel(unknown)).toBe('Selection');
    expect(quoteSourceName(unknown)).toBe('Selection');
    expect(quoteSourceName(unknown, 'x')).toBe('Selection · x');
    expect(quoteSourceLabel(unknown)).toBe('Quoted from Selection');
    const block = formatQuoteBlock(unknown, 'some text');
    expect(block).toBe('> [Selection] some text');
  });
});

describe('T49 layout-preserving passage normalization + drafts', () => {
  it('keeps indentation and inner spacing while normalizing newlines and outer blanks', () => {
    expect(normalizeQuotePassage('  first  \r\n    second\t \r\n\r\n\r\n\r\n   third  ')).toBe(
      '  first\n    second\n\n   third',
    );
    expect(normalizeQuotePassage('\n\n   \n\ttabbed\tline\n\n\n')).toBe('\ttabbed\tline');
    expect(normalizeQuotePassage('   \n\t\n ')).toBe('');
    expect(normalizeQuotePassage(undefined as unknown as string)).toBe('');
    // Prose normalization is unchanged for transcript text.
    expect(normalizeQuoteText('  a   b  ')).toBe('a b');
  });

  it('builds a Terminal draft from raw xterm selection text; null when blank', () => {
    expect(terminalQuoteDraft('  ok  \n  done  \n')).toEqual({
      role: 'terminal',
      text: '  ok\n  done',
      turnId: '',
      messageId: null,
    });
    expect(terminalQuoteDraft('   \n\t\n ')).toBeNull();
    expect(terminalQuoteDraft('   \n\t\n  ')).toBeNull();
    expect(terminalQuoteDraft('ls -la\n  total 0')).toMatchObject({
      role: 'terminal',
      text: 'ls -la\n  total 0',
    });
    expect(terminalQuoteDraft('out', 'zsh')).toMatchObject({ detail: 'zsh' });
  });

  it('builds a Review draft with the selected file path as detail; null when blank', () => {
    expect(reviewQuoteDraft('  const total = 1;\n    return total;', 'src/app.ts')).toEqual({
      role: 'review',
      text: '  const total = 1;\n    return total;',
      turnId: '',
      messageId: null,
      detail: 'src/app.ts',
    });
    expect(reviewQuoteDraft('  const total = 1;', '')).toEqual({
      role: 'review',
      text: '  const total = 1;',
      turnId: '',
      messageId: null,
    });
    expect(reviewQuoteDraft('  const total = 1;', null)).toEqual({
      role: 'review',
      text: '  const total = 1;',
      turnId: '',
      messageId: null,
    });
    expect(reviewQuoteDraft('   \n', 'src/app.ts')).toBeNull();
    expect(reviewQuoteDraft('return 1;', '  src/app.ts  ')).toMatchObject({
      detail: 'src/app.ts',
    });
  });
});

describe('T49 shared add/dedupe/cap/limit for Terminal + Review quotes', () => {
  it('adds Terminal and Review cards with source detail and empty transcript anchors', () => {
    const terminal = addMessageQuote([], terminalQuoteDraft('echo hi\n  output')!, {
      id: 'q-term',
    });
    expect(terminal.added).toBe(true);
    expect(terminal.quote).toEqual({
      id: 'q-term',
      role: 'terminal',
      text: 'echo hi\n  output',
      turnId: '',
      messageId: null,
    });
    const review = addMessageQuote(
      terminal.quotes,
      reviewQuoteDraft('  return total;', 'src/app.ts')!,
      { id: 'q-review' },
    );
    expect(review.added).toBe(true);
    expect(review.quote).toEqual({
      id: 'q-review',
      role: 'review',
      text: '  return total;',
      turnId: '',
      messageId: null,
      detail: 'src/app.ts',
    });
  });

  it('caps long terminal/review passages at 1,200 code points including the ellipsis', () => {
    const terminal = addMessageQuote([], terminalQuoteDraft('x'.repeat(5000))!, { id: 't' });
    expect(Array.from(terminal.quote?.text ?? '')).toHaveLength(MAX_QUOTE_CHARS);
    expect(terminal.quote?.text.endsWith(QUOTE_ELLIPSIS)).toBe(true);
    const review = addMessageQuote([], reviewQuoteDraft(`    ${'y'.repeat(5000)}`, 'src/app.ts')!, {
      id: 'r',
    });
    expect(review.quote?.text.endsWith(QUOTE_ELLIPSIS)).toBe(true);
    expect(Array.from(review.quote?.text ?? '')).toHaveLength(MAX_QUOTE_CHARS);
    // The 120-char detail cap applies too.
    const longPath = `src/${'nested/'.repeat(40)}file.ts`;
    const longReview = addMessageQuote([], reviewQuoteDraft('z', longPath)!, { id: 'r2' });
    expect(Array.from(longReview.quote?.detail ?? '')).toHaveLength(MAX_QUOTE_DETAIL_CHARS);
  });

  it.each(['file', 'file-comment', 'review', 'review-comment'] as const)(
    'distinguishes three filenames with identical %s excerpts', role => {
      const details = ['src/a b.ts:4', 'src/a  b.ts:4', 'src/a\u00a0b.ts:4'];
      let cards: readonly MessageQuote[] = [];
      for (const [index, detail] of details.entries()) {
        const draft: QuoteDraft = { role, detail, text: 'same', turnId: '', messageId: null };
        const result = addMessageQuote(cards, draft, { id: String(index) });
        expect(result.reason).toBe('added');
        cards = result.quotes;
        expect(addMessageQuote(cards, draft, { id: 'again' }).reason).toBe('duplicate');
      }
      expect(cards.map(card => card.detail)).toEqual(details);
      const expected = details.map(path => '> [' + quoteRoleLabel(role) + ' · ' + path + '] same');
      expect(composePromptWithQuotes('Compare', cards)).toBe('Quoted context:\n' + expected.join('\n\n') + '\n\nCompare');
    },
  );

  it('dedupes by source + detail + normalized text; same passage in another file is distinct', () => {
    const first = addMessageQuote([], reviewQuoteDraft('  const total = 1;', 'src/a.ts')!, {
      id: 'r1',
    });
    const sameAgain = addMessageQuote(
      first.quotes,
      reviewQuoteDraft('  const total = 1;  \n\n', 'src/a.ts')!,
      { id: 'r2' },
    );
    expect(sameAgain.added).toBe(false);
    expect(sameAgain.reason).toBe('duplicate');
    expect(sameAgain.quotes).toBe(first.quotes);
    const otherFile = addMessageQuote(
      first.quotes,
      reviewQuoteDraft('  const total = 1;', 'src/b.ts')!,
      { id: 'r3' },
    );
    expect(otherFile.added).toBe(true);
    expect(otherFile.quotes.map((entry) => entry.detail)).toEqual(['src/a.ts', 'src/b.ts']);
    // Same text from Terminal is a distinct source.
    const terminal = addMessageQuote(
      first.quotes,
      terminalQuoteDraft('  const total = 1;')!,
      { id: 't1' },
    );
    expect(terminal.added).toBe(true);
    const duplicateTerminal = addMessageQuote(
      terminal.quotes,
      terminalQuoteDraft('  const total = 1;  \n')!,
      { id: 't2' },
    );
    expect(duplicateTerminal.reason).toBe('duplicate');
  });

  it('shares the 3-card limit across transcript, Terminal and Review quotes', () => {
    let quotes: readonly MessageQuote[] = [];
    const drafts: QuoteDraft[] = [
      {
        role: 'user',
        text: 'a user passage',
        turnId: 'turn-1',
        messageId: 'user-1',
      },
      terminalQuoteDraft('$ npm test')!,
      reviewQuoteDraft('  return total;', 'src/app.ts')!,
    ];
    for (const [index, draft] of drafts.entries()) {
      const result = addMessageQuote(quotes, draft, { id: `q-${index}` });
      expect(result.added).toBe(true);
      quotes = result.quotes;
    }
    expect(quotes).toHaveLength(MAX_QUOTES);
    const fourth = addMessageQuote(quotes, terminalQuoteDraft('$ ls')!, { id: 'q-4' });
    expect(fourth.added).toBe(false);
    expect(fourth.reason).toBe('limit');
    expect(fourth.quotes).toBe(quotes);
    // Removing a Terminal card frees a slot for a Review card.
    const withoutTerminal = quotes.filter((entry) => entry.role !== 'terminal');
    const nextReview = addMessageQuote(
      withoutTerminal,
      reviewQuoteDraft('  const y = 2;', 'src/b.ts')!,
      { id: 'q-5' },
    );
    expect(nextReview.added).toBe(true);
    expect(nextReview.quotes).toHaveLength(MAX_QUOTES);
  });

  it('keeps transcript T46 shaped drafts free of detail and with the old normalization', () => {
    const result = addMessageQuote(
      [],
      {
        role: 'assistant',
        text: '  Hello   world  ',
        turnId: 'turn-1',
        messageId: 'assistant-1',
      },
      { id: 'q-1' },
    );
    expect(result.quote).toEqual({
      id: 'q-1',
      role: 'assistant',
      text: 'Hello world',
      turnId: 'turn-1',
      messageId: 'assistant-1',
    });
    expect('detail' in (result.quote ?? {})).toBe(false);
  });
});

describe('T49 compose prompt with Terminal + Review quotes', () => {
  it('marks Terminal and Review (with path) blocks and keeps passage layout', () => {
    const terminal = terminalQuoteDraft('$ npm test\n  PASS  src/app.test.ts')!;
    const review = reviewQuoteDraft('  if (total > 0) {\n    return total;\n  }', 'src/app.ts')!;
    const quotes: MessageQuote[] = [
      { ...terminal, id: 'q-1' },
      { ...review, id: 'q-2' },
    ];
    const composed = composePromptWithQuotes('Explain these two.', quotes);
    expect(composed).toBe(
      [
        'Quoted context:',
        '> [Terminal] $ npm test',
        '>   PASS  src/app.test.ts',
        '',
        '> [Review · src/app.ts]   if (total > 0) {',
        '>     return total;',
        '>   }',
        '',
        'Explain these two.',
      ].join('\n'),
    );
    expect(composed.match(/Quoted context:/g)).toHaveLength(1);
  });

  it('gives transcript quotes their existing [User]/[Assistant] markers and formatting', () => {
    const quotes: MessageQuote[] = [
      {
        id: 'q-1',
        role: 'user',
        text: 'a user passage',
        turnId: 't1',
        messageId: 'm1',
      },
      {
        id: 'q-2',
        role: 'assistant',
        text: 'assistant   passage\nsecond line',
        turnId: 't1',
        messageId: 'm2',
      },
    ];
    expect(composePromptWithQuotes('Compare', quotes)).toBe(
      [
        'Quoted context:',
        '> [User] a user passage',
        '',
        '> [Assistant] assistant passage',
        '> second line',
        '',
        'Compare',
      ].join('\n'),
    );
  });

  it('formats a lone Review block with its path in the marker', () => {
    expect(formatQuoteBlock('review', '  return 1;', 'src/foo.ts')).toBe(
      '> [Review · src/foo.ts]   return 1;',
    );
    expect(formatQuoteBlock('terminal', '')).toBe('');
    expect(formatQuoteBlock('terminal', '   ')).toBe('');
  });

  it('keeps a whitespace prompt empty, normalizes the path detail, and refuses unknown banners', () => {
    const review = quote('q-1', { detail: '  src/a\nb.ts  ', text: '  x = 1;' });
    expect(composePromptWithQuotes('   ', [review])).toBe(
      'Quoted context:\n> [Review · src/a b.ts]   x = 1;',
    );
    const noPath = quote('q-2', { detail: undefined, text: 'x = 1;' });
    expect(composePromptWithQuotes('', [noPath])).toBe('Quoted context:\n> [Review] x = 1;');
    // T46 guarantee: no valid quote → prompt byte-for-byte unchanged.
    expect(composePromptWithQuotes('  raw prompt  ', [quote('q', { text: '  ' })])).toBe(
      '  raw prompt  ',
    );
  });

  it('caps a huge Terminal quote block and includes at most three blocks', () => {
    const huge = quote('q-1', {
      role: 'terminal',
      detail: undefined,
      text: 'z'.repeat(5000),
    });
    const composed = composePromptWithQuotes('Prompt', [
      huge,
      quote('q-2', { role: 'terminal', detail: undefined, text: 'second' }),
      quote('q-3', { role: 'review', detail: 'src/a.ts', text: 'third' }),
      quote('q-4', { role: 'review', detail: 'src/b.ts', text: 'fourth' }),
    ]);
    expect(composed).not.toContain('fourth');
    expect(composed).toContain('> [Terminal] z');
    expect(composed).toContain('> [Review · src/a.ts] third');
    const terminalBlock = composed.split('\n\n')[0];
    expect(terminalBlock).toContain(QUOTE_ELLIPSIS);
    expect(terminalBlock.length).toBeLessThanOrEqual(
      '> [Terminal] '.length + MAX_QUOTE_CHARS + 'Quoted context:\n'.length,
    );
  });
});

describe('T53 browser page quotes', () => {
  it('labels Browser with the page host after a middle dot', () => {
    expect(quoteRoleLabel('browser')).toBe('Browser');
    expect(quoteSourceName('browser')).toBe('Browser');
    expect(quoteSourceName('browser', 'example.com')).toBe('Browser · example.com');
    expect(quoteSourceLabel('browser', 'example.com')).toBe('Quoted from Browser · example.com');
    expect(quoteSourceLabel('browser', '  ')).toBe('Quoted from Browser');
  });

  it('adds a browser quote, caps it at 1200 chars, and dedupes per host+text', () => {
    const result = addMessageQuote(
      [],
      {
        role: 'browser',
        text: '  Browse   without\nleaving the workbench.  ',
        turnId: '',
        messageId: null,
        detail: '127.0.0.1',
      },
      { id: 'q-browser' },
    );
    expect(result.added).toBe(true);
    expect(result.quote).toEqual({
      id: 'q-browser',
      role: 'browser',
      text: 'Browse without\nleaving the workbench.',
      turnId: '',
      messageId: null,
      detail: '127.0.0.1',
    });
    // Same text from another host stays a distinct quote; same host+text dedupes.
    const same = addMessageQuote(
      result.quotes,
      {
        role: 'browser',
        text: 'Browse without\nleaving the workbench.',
        turnId: '',
        messageId: null,
        detail: '127.0.0.1',
      },
      { id: 'q-2' },
    );
    expect(same.added).toBe(false);
    expect(same.reason).toBe('duplicate');
    const otherHost = addMessageQuote(
      result.quotes,
      {
        role: 'browser',
        text: 'Browse without\nleaving the workbench.',
        turnId: '',
        messageId: null,
        detail: 'example.com',
      },
      { id: 'q-3' },
    );
    expect(otherHost.added).toBe(true);
    const huge = addMessageQuote(
      [],
      {
        role: 'browser',
        text: 'word '.repeat(1000),
        turnId: '',
        messageId: null,
        detail: 'example.com',
      },
      { id: 'q-huge' },
    );
    expect(huge.quote?.text.length).toBeLessThanOrEqual(MAX_QUOTE_CHARS);
    expect(huge.quote?.text.endsWith(QUOTE_ELLIPSIS)).toBe(true);
  });

  it('composes the `[Browser · host]` marker into the prompt', () => {
    const browserQuote: MessageQuote = quote('q-browser', {
      role: 'browser',
      detail: 'example.com',
      text: 'Selected page text',
    });
    const composed = composePromptWithQuotes('Explain this', [browserQuote]);
    expect(composed).toBe(
      'Quoted context:\n> [Browser · example.com] Selected page text\n\nExplain this',
    );
    expect(formatQuoteBlock('browser', 'Plain page text', 'example.com')).toBe(
      '> [Browser · example.com] Plain page text',
    );
    // A browser quote without a detail (unknown URL) composes without a dot.
    expect(formatQuoteBlock('browser', 'Plain page text')).toBe('> [Browser] Plain page text');
  });
});
