// T46: pure transcript-quote helpers — whitespace normalization, caps,
// dedupe/limit, prompt composition (blockquote escaping, multiple quotes,
// quote-only/image-only), send rules, message anchors and floating-button
// viewport placement. No DOM here (DOM resolution is in messageQuotesDom.test).

import { describe, expect, it } from 'vitest';
import {
  COMPOSER_QUOTE_PLACEHOLDER,
  COMPOSER_QUOTE_QUEUE_PLACEHOLDER,
  MAX_QUOTES,
  MAX_QUOTE_CHARS,
  QUOTE_BUTTON_HEIGHT,
  QUOTE_BUTTON_WIDTH,
  QUOTE_CONTEXT_HEADER,
  QUOTE_COPY,
  QUOTE_DUPLICATE_TOAST,
  QUOTE_LIMIT_TOAST,
  QUOTE_ELLIPSIS,
  addMessageQuote,
  changeQuoteComment,
  capQuoteText,
  composePromptWithQuotes,
  formatQuoteBlock,
  hasQueueablePrompt,
  hasSendablePrompt,
  messageQuoteDraft,
  normalizeQuoteText,
  placeQuoteButton,
  quoteRoleLabel,
  quoteSourceLabel,
  removeMessageQuote,
  turnAssistantQuoteMessageId,
  turnUserQuoteMessageId,
  type MessageQuote,
  type QuoteDraft,
} from '../lib/messageQuotes';
import { locateReviewQuote, reviewQuoteTarget, type ReviewCommentTarget } from '../lib/reviewCommentReveal';

function draft(text: string, overrides: Partial<QuoteDraft> = {}): QuoteDraft {
  return {
    role: 'assistant',
    text,
    turnId: 'turn-1',
    messageId: 'message-1',
    ...overrides,
  };
}

it('carries staged Review identity only through genuine card edits, without prompt or JSON metadata', () => {
  const target: ReviewCommentTarget = {
    scope: {}, path: 'src/private.ts', oldPath: null, source: 'session', status: 'modified',
    snapshot: 'internal-only', snapshotTime: 10, base: null, branch: null, comparison: null, whitespace: false,
    comment: {
      id: 'note-1', workspacePath: '/home/unshared', path: 'src/private.ts', oldPath: null, sessionId: 'owner',
      source: 'session', line: 2, side: 'new', lineText: 'const example = 1;', hunkKey: 'header', body: 'Check',
      createdAt: 1, updatedAt: 1, author: 'You',
    },
    root: null,
  };
  const original = draft('quoted text', { role: 'review-comment', detail: 'src/private.ts:2' });
  const forged = { ...original };
  locateReviewQuote(original, target);
  expect(reviewQuoteTarget(forged)).toBeUndefined();
  const initial = addMessageQuote([], original, { id: 'card' });
  const accepted = initial.quotes[0];
  expect(reviewQuoteTarget(accepted)).toBe(target);
  const duplicate = addMessageQuote(initial.quotes, forged, { id: 'copy' });
  expect(duplicate.added).toBe(false);
  expect(reviewQuoteTarget(duplicate.quotes[0])).toBe(target);
  let current = initial.quotes;
  for (const step of [{ type: 'open' }, { type: 'edit', text: 'my edit' }, { type: 'save' },
    { type: 'open' }, { type: 'cancel' }] as const) {
    current = changeQuoteComment(current, current[0], step);
    expect(reviewQuoteTarget(current[0])).toBe(target);
    expect(reviewQuoteTarget({ ...current[0] })).toBeUndefined();
  }
  const wire = JSON.stringify(current);
  expect(wire).not.toMatch(/internal-only|unshared|note-1/);
  expect(reviewQuoteTarget(JSON.parse(wire)[0])).toBeUndefined();
  expect(composePromptWithQuotes('request', current)).toBe(composePromptWithQuotes('request', JSON.parse(wire)));
  expect(composePromptWithQuotes('request', current)).toContain('my edit');
});

function quote(id: string, text: string, overrides: Partial<MessageQuote> = {}): MessageQuote {
  return {
    id,
    role: 'assistant',
    text,
    turnId: 'turn-1',
    messageId: 'message-1',
    ...overrides,
  };
}

describe('T46 quote text normalization + caps', () => {
  it('trims, normalizes newlines/NBSP and collapses runs of whitespace moderately', () => {
    expect(normalizeQuoteText('  Hello   world\tfrom\r\n  the   transcript  ')).toBe(
      'Hello world from\nthe transcript',
    );
    expect(normalizeQuoteText('a\u00a0\u00a0b')).toBe('a b');
    // Each line is trimmed; single blank lines survive, 2+ collapse to one.
    expect(normalizeQuoteText('\n\n  first  \n\n\n\n   second line  \n\n')).toBe(
      'first\n\nsecond line',
    );
    expect(normalizeQuoteText('line one\n  indented code\n  next code')).toBe(
      'line one\nindented code\nnext code',
    );
  });

  it('returns an empty string for blank/non-string input and keeps single line breaks', () => {
    expect(normalizeQuoteText('   \n\t\n ')).toBe('');
    expect(normalizeQuoteText('')).toBe('');
    expect(normalizeQuoteText(undefined as unknown as string)).toBe('');
    expect(normalizeQuoteText('one\ntwo\nthree')).toBe('one\ntwo\nthree');
  });

  it('caps long text to max code points including the ellipsis, never splitting an emoji', () => {
    expect(capQuoteText('short', 10)).toBe('short');
    expect(capQuoteText('1234567890', 10)).toBe('1234567890');
    expect(capQuoteText('12345678901', 10)).toBe('123456789…');
    expect(capQuoteText('12345678901', 10)).toHaveLength(10);
    // Trailing whitespace before the cut is dropped instead of leaving " …".
    expect(capQuoteText('12345   67890', 8)).toBe('12345…');
    // Emoji count as one code point and are never cut in half.
    const emoji = capQuoteText('😀😀😀😀😀', 4);
    expect(Array.from(emoji)).toEqual(['😀', '😀', '😀', QUOTE_ELLIPSIS]);
    expect(capQuoteText('x'.repeat(5000))).toHaveLength(MAX_QUOTE_CHARS);
    expect(capQuoteText('x'.repeat(5000)).endsWith(QUOTE_ELLIPSIS)).toBe(true);
    // Already-capped text is unchanged when capped again.
    const once = capQuoteText('y'.repeat(3000));
    expect(capQuoteText(once)).toBe(once);
  });

  it('uses the established T21/T46 copy and a 3-quote cap', () => {
    expect(MAX_QUOTES).toBe(3);
    expect(MAX_QUOTE_CHARS).toBe(1200);
    expect(quoteRoleLabel('user')).toBe('User');
    expect(quoteRoleLabel('assistant')).toBe('Assistant');
    expect(quoteSourceLabel('user')).toBe('Quoted from User');
    expect(quoteSourceLabel('assistant')).toBe('Quoted from Assistant');
    expect(QUOTE_COPY.action).toBe('Quote');
    expect(QUOTE_COPY.quoteMessage).toBe('Quote message');
    expect(QUOTE_COPY.quoteSelection).toBe('Quote selection');
    expect(QUOTE_COPY.remove).toBe('Remove quote');
    expect(QUOTE_COPY.clearAll).toBe('Clear all');
    expect(QUOTE_COPY.context).toBe('Quoted context');
    expect(QUOTE_LIMIT_TOAST).toBe('Up to 3 quotes.');
    expect(QUOTE_DUPLICATE_TOAST).toBe('Already quoted.');
    expect(COMPOSER_QUOTE_PLACEHOLDER).toBe('Add a question about this quote…');
    expect(COMPOSER_QUOTE_QUEUE_PLACEHOLDER).toBe('Add a follow-up about this quote…');
  });
});

describe('T46 add / dedupe / limit / remove quote cards', () => {
  it('preserves only selected assistant code through capture, comment editing, caps and prompt composition', () => {
    const body = '\tif ready:\r\n    emit("two  words")\r\n\r\n\t> next\tstep';
    const source = draft(body, { layout: 'code' });
    const added = addMessageQuote([], source, { id: 'code' });
    expect(added.quote).toEqual({ ...source, id: 'code', text: body.replaceAll('\r\n', '\n') });
    expect(addMessageQuote(added.quotes, source, { id: 'copy' }).reason).toBe('duplicate');
    expect(addMessageQuote(added.quotes, { ...source, text: body.replace('  words', ' words') },
      { id: 'other' }).added).toBe(true);
    let cards = added.quotes;
    for (const stage of [{ type: 'open' }, { type: 'edit', text: 'Note' }, { type: 'save' }] as const) {
      cards = changeQuoteComment(cards, cards[0], stage);
    }
    expect(composePromptWithQuotes('Try it', cards)).toBe(
      'Quoted context:\n> [Assistant] \tif ready:\n>     emit("two  words")\n>\n> \t> next\tstep\n\nNote\n\nTry it');
    const long = draft('\t' + '🌲'.repeat(MAX_QUOTE_CHARS), { layout: 'code' });
    const capped = addMessageQuote([], long, { id: 'long' }).quote!;
    expect(capped.text).toBe('\t' + '🌲'.repeat(MAX_QUOTE_CHARS - 2) + '…');
    expect(addMessageQuote([], draft('\n \t ', { layout: 'code' }), { id: 'blank' }).reason).toBe('empty');
    for (const item of [draft(body), draft(body, { role: 'user', layout: 'code' })]) {
      const prose = addMessageQuote([], item, { id: 'prose' }).quote!;
      expect(prose.layout).toBeUndefined();
      expect(prose.text).toBe('if ready:\nemit("two words")\n\n> next step');
    }
  });

  it('adds a normalized, capped quote with role, turn/message ids and caller id', () => {
    const result = addMessageQuote([], draft('  Hello   world  ', { role: 'user' }), { id: 'q-1' });
    expect(result.added).toBe(true);
    expect(result.reason).toBe('added');
    expect(result.quote).toEqual({
      id: 'q-1',
      role: 'user',
      text: 'Hello world',
      turnId: 'turn-1',
      messageId: 'message-1',
    });
    expect(result.quotes).toEqual([result.quote]);
  });

  it('caps a whole-message quote (long assistant prose) at 1,200 chars with an ellipsis', () => {
    const long = 'word '.repeat(1000);
    const result = addMessageQuote([], draft(long, { role: 'assistant' }), { id: 'q-long' });
    const text = result.quote?.text ?? '';
    expect(text.length).toBe(MAX_QUOTE_CHARS);
    expect(text.endsWith(QUOTE_ELLIPSIS)).toBe(true);
    expect(text.startsWith('word word')).toBe(true);
  });

  it('rejects blank text without changing the list', () => {
    const current = [quote('q-1', 'kept')];
    const result = addMessageQuote(current, draft('  \n\t '), { id: 'q-2' });
    expect(result.added).toBe(false);
    expect(result.reason).toBe('empty');
    expect(result.quotes).toBe(current);
    expect(result.quote).toBeUndefined();
  });

  it('dedupes by role + normalized text and keeps the same array reference', () => {
    const current = [quote('q-1', 'Hello world')];
    const dup = addMessageQuote(
      current,
      draft('  Hello   world  ', { role: 'assistant' }),
      { id: 'q-2' },
    );
    expect(dup.added).toBe(false);
    expect(dup.reason).toBe('duplicate');
    expect(dup.quotes).toBe(current);
    // Same text from the other role is a distinct quote.
    const otherRole = addMessageQuote(current, draft('Hello world', { role: 'user' }), {
      id: 'q-3',
    });
    expect(otherRole.added).toBe(true);
    expect(otherRole.quotes.map((q) => q.role)).toEqual(['assistant', 'user']);
  });

  it('allows three quotes and refuses the fourth with the limit reason', () => {
    let quotes: readonly MessageQuote[] = [];
    for (let index = 0; index < 3; index += 1) {
      const result = addMessageQuote(quotes, draft(`quote ${index}`), { id: `q-${index}` });
      expect(result.added).toBe(true);
      quotes = result.quotes;
    }
    expect(quotes).toHaveLength(3);
    const fourth = addMessageQuote(quotes, draft('quote 3'), { id: 'q-3' });
    expect(fourth.added).toBe(false);
    expect(fourth.reason).toBe('limit');
    expect(fourth.quotes).toBe(quotes);
  });

  it('honours maxQuotes / maxChars overrides and keeps distinct turn metadata', () => {
    const one = addMessageQuote([], draft('one'), { id: 'a', maxQuotes: 1 });
    expect(one.added).toBe(true);
    const blocked = addMessageQuote(one.quotes, draft('two'), { id: 'b', maxQuotes: 1 });
    expect(blocked.reason).toBe('limit');
    const capped = addMessageQuote([], draft('abcdefghij', { turnId: 'turn-9' }), {
      id: 'c',
      maxChars: 6,
    });
    expect(capped.quote?.text).toBe('abcde…');
    expect(capped.quote?.turnId).toBe('turn-9');
  });

  it('removes one card by id and leaves the list alone for unknown ids', () => {
    const current = [quote('q-1', 'one'), quote('q-2', 'two'), quote('q-3', 'three')];
    const withoutTwo = removeMessageQuote(current, 'q-2');
    expect(withoutTwo.map((q) => q.id)).toEqual(['q-1', 'q-3']);
    expect(removeMessageQuote(current, 'missing')).toBe(current);
    let cleared: readonly MessageQuote[] = current;
    for (const item of current) cleared = removeMessageQuote(cleared, item.id);
    expect(cleared).toEqual([]);
  });
});

describe('T46 composePromptWithQuotes', () => {
  const assistant = quote('q-1', 'first line\nsecond line', { role: 'assistant' });
  const user = quote('q-2', 'a user passage', {
    role: 'user',
    turnId: 'turn-2',
    messageId: 'message-2',
  });

  it('returns the prompt unchanged when there are no valid quotes', () => {
    expect(composePromptWithQuotes('Explain this', [])).toBe('Explain this');
    expect(composePromptWithQuotes('', [])).toBe('');
    expect(composePromptWithQuotes('   ', [])).toBe('   ');
    expect(composePromptWithQuotes('Keep me', [quote('q', '   ')])).toBe('Keep me');
    expect(composePromptWithQuotes('Keep me', [quote('q', '')])).toBe('Keep me');
  });

  it('prepends the Quoted context header and blockquotes every line with the role', () => {
    const composed = composePromptWithQuotes('Explain this', [assistant]);
    expect(composed).toBe(
      [
        'Quoted context:',
        '> [Assistant] first line',
        '> second line',
        '',
        'Explain this',
      ].join('\n'),
    );
    expect(composed.startsWith(`${QUOTE_CONTEXT_HEADER}\n`)).toBe(true);
  });

  it('prefixes blank lines and lines containing > so quoted text cannot escape the quote', () => {
    const tricky = quote('q', 'first\n\n> not a new quote\nlast\n\n<user prompt>');
    const composed = composePromptWithQuotes('Real prompt', [tricky]);
    expect(composed).toBe(
      [
        'Quoted context:',
        '> [Assistant] first',
        '>',
        '> > not a new quote',
        '> last',
        '>',
        '> <user prompt>',
        '',
        'Real prompt',
      ].join('\n'),
    );
    // The only unquoted line after the header is the user's real prompt.
    const lines = composed.split('\n');
    expect(lines[0]).toBe('Quoted context:');
    expect(lines.slice(1, -2).every((line) => line === '' || line.startsWith('>'))).toBe(true);
    expect(lines[lines.length - 1]).toBe('Real prompt');
  });

  it('separates multiple quotes as their own blockquote blocks under one header', () => {
    const composed = composePromptWithQuotes('Compare these', [assistant, user]);
    expect(composed).toBe(
      [
        'Quoted context:',
        '> [Assistant] first line',
        '> second line',
        '',
        '> [User] a user passage',
        '',
        'Compare these',
      ].join('\n'),
    );
    expect(composed.match(/Quoted context:/g)).toHaveLength(1);
  });

  it('preserves the raw user prompt verbatim after a blank line', () => {
    const prompt = '  Keep **markdown** and\n\nblank lines  ';
    expect(composePromptWithQuotes(prompt, [assistant])).toBe(
      `Quoted context:\n> [Assistant] first line\n> second line\n\n${prompt}`,
    );
  });

  it('supports an empty prompt (image-only send) and drops a whitespace-only prompt', () => {
    expect(composePromptWithQuotes('', [assistant])).toBe(
      'Quoted context:\n> [Assistant] first line\n> second line',
    );
    expect(composePromptWithQuotes('   \n ', [assistant])).toBe(
      'Quoted context:\n> [Assistant] first line\n> second line',
    );
  });

  it('includes at most three quotes and caps each block, bounding the quoted context', () => {
    const huge = quote('q', 'z'.repeat(5000));
    const four = [huge, quote('q2', 'bb'), quote('q3', 'cc'), quote('q4', 'dd')];
    const composed = composePromptWithQuotes('Prompt', four);
    expect(composed).not.toContain('> [Assistant] dd');
    expect(composed.match(/^> \[Assistant\]/gm)).toHaveLength(3);
    // The long block body (after the role marker) is capped at MAX_QUOTE_CHARS.
    const longLine = composed
      .split('\n')
      .find((line) => line.startsWith('> [Assistant] ') && line.length > 100);
    expect(longLine).toBeDefined();
    expect(longLine?.length).toBeLessThanOrEqual(MAX_QUOTE_CHARS + '> [Assistant] '.length);
    expect(longLine?.endsWith(QUOTE_ELLIPSIS)).toBe(true);
    // Total quoted content: 3 blocks × (1200 + role marker + "> ") + header/blanks.
    expect(composed.length).toBeLessThan(3 * (MAX_QUOTE_CHARS + 20) + 64);
    // Deterministic for identical input.
    expect(composePromptWithQuotes('Prompt', four)).toBe(composed);
  });

  it('never trims or truncates the user prompt, and is deterministic', () => {
    const prompt = 'L'.repeat(4000);
    const first = composePromptWithQuotes(prompt, [assistant]);
    expect(first.endsWith(prompt)).toBe(true);
    expect(composePromptWithQuotes(prompt, [assistant])).toBe(first);
  });

  it('formats a single block quote (formatQuoteBlock) with role and normalized text', () => {
    expect(formatQuoteBlock('user', '  hello\n\n world  ')).toBe('> [User] hello\n>\n> world');
    expect(formatQuoteBlock('assistant', '   ')).toBe('');
  });
});

describe('T46 send/queue prompt rules (quotes alone never send)', () => {
  it('requires prompt text or images; quotes are not part of the predicate', () => {
    expect(hasSendablePrompt('', 0)).toBe(false);
    expect(hasSendablePrompt('   \n ', 0)).toBe(false);
    expect(hasSendablePrompt('Question?', 0)).toBe(true);
    expect(hasSendablePrompt('', 1)).toBe(true);
    expect(hasSendablePrompt('   ', 1)).toBe(true);
    expect(hasSendablePrompt('Question?', 2)).toBe(true);
    expect(hasSendablePrompt('Question?', Number.NaN)).toBe(true);
  });

  it('requires real prompt text to queue (T23 queue is text-only)', () => {
    expect(hasQueueablePrompt('')).toBe(false);
    expect(hasQueueablePrompt('  \n')).toBe(false);
    expect(hasQueueablePrompt('queued prompt')).toBe(true);
  });
});

describe('T46 message ids + quote drafts from turns', () => {
  const blocks = [
    { kind: 'text' as const, id: 'b1', seq: 0, messageId: 'assistant-1', text: 'first' },
    { kind: 'text' as const, id: 'b2', seq: 1, messageId: 'assistant-2', text: 'second' },
    { kind: 'compaction' as const, id: 'c1', seq: 2, summary: 'compact' },
  ];
  const tools = [
    {
      callId: 'call-1',
      messageId: 'assistant-2',
      name: 'read',
      arguments: {},
      argumentsText: '{}',
      status: 'completed' as const,
      progress: '',
      output: '',
      isError: false,
      truncated: false,
      images: [],
      diff: null,
      durationMs: null,
      startedAt: null,
      finishedAt: null,
      seq: 3,
    },
  ];

  it('resolves the user request id and the last assistant block/tool message id', () => {
    expect(turnUserQuoteMessageId({ request: { id: 'user-1', text: 'hi', createdAt: 1 } })).toBe(
      'user-1',
    );
    expect(turnUserQuoteMessageId({ request: { id: null, text: 'hi', createdAt: null } })).toBeNull();
    expect(turnUserQuoteMessageId({ request: null })).toBeNull();
    expect(turnAssistantQuoteMessageId({ blocks, tools })).toBe('assistant-2');
    // The compaction summary is not an author message; fall through to the tool.
    expect(
      turnAssistantQuoteMessageId({
        blocks: [{ kind: 'compaction', id: 'c1', seq: 0, summary: 's' }],
        tools,
      }),
    ).toBe('assistant-2');
    // Optimistic/streaming assistant turns never fall back to the user request id.
    expect(turnAssistantQuoteMessageId({ blocks: [], tools: [] })).toBeNull();
  });

  it('builds a quote draft with the role-appropriate message anchor and normalized text', () => {
    const turn = {
      id: 'turn-1',
      request: { id: 'user-1', text: 'hi', createdAt: 1 },
      blocks,
      tools,
    };
    expect(messageQuoteDraft(turn, 'user', '  hello   there  ')).toEqual({
      role: 'user',
      text: 'hello there',
      turnId: 'turn-1',
      messageId: 'user-1',
    });
    expect(messageQuoteDraft(turn, 'assistant', 'full assistant prose')).toEqual({
      role: 'assistant',
      text: 'full assistant prose',
      turnId: 'turn-1',
      messageId: 'assistant-2',
    });
    expect(messageQuoteDraft(turn, 'assistant', '   ')).toBeNull();
    expect(
      messageQuoteDraft({ id: 'turn-2', request: null, blocks: [], tools: [] }, 'assistant', 'x'),
    ).toEqual({ role: 'assistant', text: 'x', turnId: 'turn-2', messageId: null });
  });
});

describe('T46 floating Quote button placement', () => {
  const size = { width: QUOTE_BUTTON_WIDTH, height: QUOTE_BUTTON_HEIGHT };

  it('prefers sitting inline just after the selection end, centred on its line', () => {
    const placed = placeQuoteButton(
      { left: 300, top: 200, right: 460, bottom: 220 },
      { width: 1440, height: 920 },
    );
    expect(placed).toEqual({ left: 466, top: 195, side: 'right' });
    expect(placed.left).toBe(460 + 6);
    expect(placed.top + QUOTE_BUTTON_HEIGHT / 2).toBe(210);
  });

  it('falls back below the selection end (right-aligned) when the right edge is too close', () => {
    const placed = placeQuoteButton(
      { left: 1350, top: 100, right: 1430, bottom: 120 },
      { width: 1440, height: 920 },
    );
    expect(placed).toEqual({ left: 1430 - QUOTE_BUTTON_WIDTH, top: 126, side: 'below' });
  });

  it('flips above the selection when there is no inline/below room (940×640)', () => {
    const placed = placeQuoteButton(
      { left: 800, top: 600, right: 930, bottom: 620 },
      { width: 940, height: 640 },
    );
    expect(placed.side).toBe('above');
    expect(placed.top).toBe(600 - 6 - QUOTE_BUTTON_HEIGHT);
    expect(placed.left).toBe(930 - QUOTE_BUTTON_WIDTH);
  });

  it('clamps left/right inside the viewport with an 8px inset', () => {
    const farRight = placeQuoteButton(
      { left: 1400, top: 100, right: 1500, bottom: 120 },
      { width: 1440, height: 920 },
    );
    expect(farRight.left).toBe(1440 - 8 - QUOTE_BUTTON_WIDTH);
    expect(farRight.top).toBe(126);
    expect(farRight.side).toBe('below');
    const farLeft = placeQuoteButton(
      { left: 2, top: 100, right: 20, bottom: 120 },
      { width: 1440, height: 920 },
    );
    expect(farLeft.left).toBe(26);
    expect(farLeft.left).toBeGreaterThanOrEqual(8);
    const narrow = placeQuoteButton(
      { left: 30, top: 40, right: 90, bottom: 60 },
      { width: 100, height: 90 },
      { width: 76, height: 30, inset: 8 },
    );
    expect(narrow.left).toBeGreaterThanOrEqual(8);
    expect(narrow.left + 76).toBeLessThanOrEqual(100 - 8);
    expect(narrow.top).toBeGreaterThanOrEqual(8);
    expect(narrow.top + 30).toBeLessThanOrEqual(90 - 8);
  });

  it('clamps a top/bottom edge selection and tolerates non-finite geometry', () => {
    const topEdge = placeQuoteButton(
      { left: 20, top: 4, right: 80, bottom: 16 },
      { width: 1440, height: 920 },
    );
    expect(topEdge.top).toBeGreaterThanOrEqual(8);
    const bottomEdge = placeQuoteButton(
      { left: 1350, top: 905, right: 1430, bottom: 918 },
      { width: 1440, height: 920 },
    );
    expect(bottomEdge.side).toBe('above');
    expect(bottomEdge.top).toBeGreaterThanOrEqual(8);
    expect(bottomEdge.top + QUOTE_BUTTON_HEIGHT).toBeLessThanOrEqual(920 - 8);
    const weird = placeQuoteButton(
      { left: Number.NaN, top: Number.NaN, right: Number.NaN, bottom: Number.NaN },
      { width: 1440, height: 920 },
    );
    expect(Number.isFinite(weird.left)).toBe(true);
    expect(Number.isFinite(weird.top)).toBe(true);
    expect(weird.left).toBeGreaterThanOrEqual(8);
    expect(weird.top).toBeGreaterThanOrEqual(8);
    expect(size).toEqual({ width: 76, height: 30 });
  });
});
