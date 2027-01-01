import { afterEach, expect, it, vi } from 'vitest';
import { buildTurnsFromMessages } from '../lib/ledger';
import { capQuoteText, changeQuoteComment, MAX_FILE_CONTEXT_CHARS, type MessageQuote } from '../lib/messageQuotes';
import {
  checkSourceQuotes, hasSourceQuote, isDetachedExcerpt, keepSourceQuote, needsSourceReview, sourceQuoteReview,
  sourceQuoteTarget, type SourceQuoteChecks,
} from '../lib/sourceCommentQuotes';
import { reviewQuoteTarget } from '../lib/reviewCommentReveal';
import {
  canHoldQuotes, holdQuotes, inheritQuoteOrigin, isHeldQuote, originalHeldQuotes, parkQuotes, rememberQuoteOrigin,
  rememberAddedExcerpt, sameQuoteSources, verifyHeldQuotes, verifyParkedQuotes,
} from '../lib/parkedQuotes';
import {
  assistantMessage, MESSAGE_ID, MESSAGE_ID_2, NOW, reasoningPart, SESSION_ID_2, session,
  textPart, toolCallPart, toolMessage, toolResultPart, userMessage,
} from './fixtures';

const user = userMessage(MESSAGE_ID, 'Read the notes again');
const assistant = assistantMessage(MESSAGE_ID_2, [reasoningPart('private thought'), textPart('Read chapter 例🌲 now')]);
const board = (messages = [user, assistant]) => ({
  workspacePath: 'C:/app', activeSession: session(), turns: buildTurnsFromMessages(messages),
});
const request: MessageQuote = {
  id: 'quote-1', role: 'user', turnId: 'turn-' + MESSAGE_ID, messageId: MESSAGE_ID, text: 'Read the notes',
};
const reply: MessageQuote = {
  ...request, id: 'quote-2', role: 'assistant', messageId: MESSAGE_ID_2, text: 'chapter 例🌲', comment: 'Check 🍐',
};
afterEach(() => vi.unstubAllGlobals());

function capture(cards: MessageQuote[], source = board()) {
  for (const card of cards) rememberQuoteOrigin(card, source);
  return parkQuotes(cards, source);
}

it('never substitutes a matching final reply for an earlier or unattributed selection', async () => {
  const earlier = assistantMessage(SESSION_ID_2, [textPart('Earlier chapter 例🌲 response')]);
  const source = board([user, earlier, assistant]);
  for (const messageId of [null, SESSION_ID_2]) {
    const card = { ...reply, messageId };
    expect(capture([card], source)).toBeUndefined();
    expect(await holdQuotes([card], source)).toBeUndefined();
  }
  const actual = { ...reply };
  rememberQuoteOrigin(actual, source);
  const held = (await holdQuotes([actual], source))!;
  expect(held).toEqual([actual]);
  expect(await verifyHeldQuotes(held, source)).toBe(true);
  expect(await verifyHeldQuotes(held, board([user, assistant]))).toBe(false);
  expect(await verifyHeldQuotes(held, board([user, assistant, earlier]))).toBe(false);
});

it('holds literal selected code only against its original saved source and carries layout across review', async () => {
  const text = '\tif ready:\n    emit("two  words")';
  const card: MessageQuote = { ...reply, text, layout: 'code' };
  const source = 'Before\r\n\r\n~~~python\r\n' + text.replace('\n', '\r\n') + '\r\n~~~';
  const make = (raw: string) => board([user, assistantMessage(MESSAGE_ID_2, [textPart(raw)])]);
  const initial = make(source);
  const parked = capture([card], initial)!;
  const held = (await holdQuotes([card], initial))!;
  expect(held).toEqual([card]);
  expect(parked.cards).toEqual(held);
  expect(JSON.stringify(held)).not.toMatch(/Before|~~~|python/);
  expect(await verifyHeldQuotes(held, make(source))).toBe(true);
  expect(await verifyParkedQuotes(parked, make(source))).toBe(true);
  const edited = { ...held[0], comment: 'Edited' };
  inheritQuoteOrigin(held[0], edited);
  expect(await verifyHeldQuotes([edited], initial)).toBe(true);
  const altered = { ...edited, layout: undefined };
  inheritQuoteOrigin(edited, altered);
  expect(isHeldQuote(altered)).toBe(false);
  expect(await verifyHeldQuotes([altered], initial)).toBe(false);
  for (const changed of [source.replace('  words', ' words'), source.replace('\t', '    '), source + '!']) {
    expect(await verifyHeldQuotes(held, make(changed))).toBe(false);
    expect(await verifyParkedQuotes(parked, make(changed))).toBe(false);
  }
  expect(capture([{ ...card }], make(source.replace('  words', ' words')))).toBeUndefined();
  expect(capture([{ ...card, text: 'two words' }], make('**two** words'))).toBeUndefined();
  expect(capture([{ ...card, messageId: null }], initial)).toBeUndefined();
  expect(capture([{ ...request, layout: 'code' }], initial)).toBeUndefined();
});

it('binds exact user and answer passages to reconstructed persisted turns, stripping extra fields', async () => {
  const transient = { ...reply, raw: 'editor state', permit: { id: 'unknown' } };
  const saved = capture([request, transient])!;
  expect(saved.cards).toEqual([request, reply]);
  expect(saved.cards[1]).not.toBe(transient);
  expect(Object.isFrozen(saved.cards)).toBe(true);
  expect(Object.isFrozen(saved.cards[0])).toBe(true);
  expect(JSON.stringify(saved)).not.toMatch(/private thought|editor state|Read chapter|notes again|permit/);
  transient.comment = 'later edit';
  expect(await verifyParkedQuotes(saved, board())).toBe(true);
  expect(saved.cards[1].comment).toBe('Check 🍐');
});

it('binds a rendered selection to the original Markdown, including the target, message time and saved root', async () => {
  const text = 'Read **chapter** [例🌲](notes.md) soon';
  const message = assistantMessage(MESSAGE_ID_2, [textPart(text)]);
  const source = board([user, message]);
  const card = { ...reply };
  const parked = capture([card], source)!;
  const held = (await holdQuotes([card], source))!;
  expect(isHeldQuote(card)).toBe(false);
  expect(isHeldQuote(parked.cards[0])).toBe(true);
  expect(await verifyHeldQuotes(parked.cards, source)).toBe(true);
  expect(await verifyHeldQuotes(held, source)).toBe(true);
  expect(held).toEqual([card]);
  expect(JSON.stringify([held, parked])).not.toMatch(/notes\.md|\*\*chapter|soon/);
  for (const replacement of [
    board([user, assistantMessage(MESSAGE_ID_2, [textPart(text.replace('notes.md', 'other.md'))])]),
    board([user, assistantMessage(MESSAGE_ID_2, [textPart(text.replaceAll('**', '__'))])]),
    board([user, { ...message, created_at: message.created_at + 1 }]),
    board([user, { ...message, id: SESSION_ID_2 }]),
    { ...source, workspacePath: 'C:/different' }, { ...source, activeSessionId: SESSION_ID_2 },
    { ...source, activeSession: session({ created_at: source.activeSession.created_at + 1 }) },
  ]) {
    expect(await holdQuotes([card], replacement)).toBeUndefined();
    expect(await verifyHeldQuotes(held, replacement)).toBe(false);
    expect(await verifyParkedQuotes(parked, replacement)).toBe(false);
  }
});

it('requires fresh proof for every restored copy even when its label is a raw substring', async () => {
  const message = (target: string) => assistantMessage(MESSAGE_ID_2, [textPart('Read [chapter 例🌲](' + target + ')')]);
  const source = board([user, message('notes.md')]);
  const live = [{ ...request }, { ...reply }];
  const saved = capture(live, source)!;
  expect(live.some(isHeldQuote)).toBe(false);
  expect(saved.cards.every(isHeldQuote)).toBe(true);
  expect(originalHeldQuotes(saved.cards)).toBe(false);
  expect(await verifyHeldQuotes(saved.cards, source)).toBe(true);
  expect(await verifyHeldQuotes(live, source)).toBe(false);
  expect(await verifyHeldQuotes(saved.cards.map(card => ({ ...card })), source)).toBe(false);
  expect(await verifyHeldQuotes(saved.cards, board([user, message('moved.md')]))).toBe(false);
  const replaced = board([userMessage(MESSAGE_ID, 'Read the notes later'), message('notes.md')]);
  expect(await verifyHeldQuotes(saved.cards, replaced)).toBe(false);
  expect(await verifyHeldQuotes(saved.cards.slice(1), replaced)).toBe(true);
  expect(await verifyHeldQuotes(saved.cards, { ...source, activeSession: session({ created_at: NOW + 123 }) })).toBe(false);
  expect(JSON.stringify(saved)).not.toMatch(/again|notes\.md/);
});

it('never projects user markup, reasoning, tools, or prose belonging to another assistant message', () => {
  const text = 'Read **chapter** 例🌲 now';
  const requestCard = { ...request, text: reply.text };
  expect(capture([requestCard], board([userMessage(MESSAGE_ID, text)]))).toBeUndefined();
  for (const history of [
    [user, assistantMessage(MESSAGE_ID_2, [reasoningPart(text), textPart('Other')])],
    [user, assistantMessage(MESSAGE_ID_2, [textPart('Other'), toolCallPart('test', 'read', {})]),
      toolMessage(SESSION_ID_2, [toolResultPart('test', 'read', text)])],
    [user, assistantMessage(SESSION_ID_2, [textPart(text)]),
      assistantMessage(MESSAGE_ID_2, [textPart('Other')])],
    [user, assistantMessage(MESSAGE_ID_2, [textPart('~~~\n' + text + '\n~~~')])],
  ]) expect(capture([{ ...reply }], board(history))).toBeUndefined();
});

it('rejects a partially matching set even when each visible excerpt still appears', async () => {
  const saved = capture([request, reply])!;
  for (const messages of [
    [userMessage(MESSAGE_ID, 'Read the notes again!'), assistant],
    [user, assistantMessage(MESSAGE_ID_2, [textPart('Read  chapter 例🌲 now')])],
    [user, assistantMessage(MESSAGE_ID_2, [textPart('NEW chapter 例🌲 suffix')])],
    [user, { ...assistant, id: SESSION_ID_2 }],
    [user, { ...assistant, created_at: NOW + 1 }],
    [user, { ...assistant, session_id: SESSION_ID_2 }],
    [user, assistantMessage(MESSAGE_ID_2, [textPart('Read chapter '), textPart('例🌲 now')])],
    [user, assistantMessage(MESSAGE_ID_2, [textPart('Read chapter ')]),
      assistantMessage(MESSAGE_ID_2, [textPart('例🌲 now')])],
    [{ ...user, created_at: NOW - 1 }, assistant],
    [{ ...user, session_id: SESSION_ID_2 }, assistant],
    [user], [user, assistant, user, assistant],
  ]) {
    expect(await verifyParkedQuotes(saved, board(messages))).toBe(false);
  }
  expect(await verifyParkedQuotes(saved, { ...board(), activeSession: session({ id: SESSION_ID_2 }) })).toBe(false);
  const synthetic = board();
  synthetic.turns[0].blocks = [...synthetic.turns[0].blocks];
  expect(parkQuotes([reply], synthetic)).toBeUndefined();
});

it('checks the exact message at capture, at switch and at restoration, even across intervening edits', async () => {
  const quote = { ...reply };
  const changed = board([user, assistantMessage(MESSAGE_ID_2, [textPart('NOT chapter 例🌲 now')])]);
  expect(parkQuotes([quote], board())).toBeUndefined();
  rememberQuoteOrigin(quote, board());
  const captured = parkQuotes([quote], changed)!;
  expect(await verifyParkedQuotes(captured, changed)).toBe(false);
  expect(await verifyParkedQuotes(captured, board())).toBe(false);
  const reset = parkQuotes([quote], board())!;
  const reused = parkQuotes(reset.cards, board())!;
  expect(await verifyParkedQuotes(reused, board())).toBe(true);
  expect(await verifyParkedQuotes(reused, { ...board(), workspacePath: 'C:/next' })).toBe(false);
});

it('ignores transient, private, unsupported and still edited cards without saving the other quotes', () => {
  const source = board();
  for (const change of [
    { role: 'terminal' }, { role: 'file' }, { role: 'review-comment' }, { role: 'browser' },
    { text: 'private thought' }, { text: '/secret key' }, { detail: 'secret.md' },
    { commentDraft: '' }, { comment: '/connect key' }, { comment: 'z'.repeat(1201) },
    { turnId: 'live-1' }, { messageId: null }, { messageId: MESSAGE_ID }, { id: request.id },
    { id: 'quote-0' }, { text: 'chapter 例🌳' },
  ] as Partial<MessageQuote>[]) {
    expect(capture([request, { ...reply, ...change }], source)).toBeUndefined();
  }
  expect(parkQuotes([request, reply, reply], source)).toBeUndefined();
  for (const text of ['/secret value chapter 例🌲', 'x'.repeat(65536) + 'chapter 例🌲']) {
    expect(capture([reply], board([user, assistantMessage(MESSAGE_ID_2, [textPart(text)])]))).toBeUndefined();
  }
  source.turns[0].status = 'streaming';
  expect(capture([request, reply], source)).toBeUndefined();
});

it('supports capped whole-message quotes and refuses changed tails or unavailable verification', async () => {
  const text = '☕'.repeat(1550);
  const card = { ...request, text: capQuoteText(text) };
  const source = board([userMessage(MESSAGE_ID, text)]);
  const saved = capture([card], source)!;
  expect(await verifyParkedQuotes(saved, source)).toBe(true);
  expect(await verifyParkedQuotes(saved, board([userMessage(MESSAGE_ID, text + '!')]))).toBe(false);
  vi.stubGlobal('crypto', {});
  expect(await verifyParkedQuotes(saved, source)).toBe(false);
});

it('recognizes only the verified, complete, ordered quote set for editing or undoing a held row', async () => {
  const source = board();
  const cards = [{ ...request }, { ...reply }];
  const parked = capture(cards, source)!;
  const saved = (await holdQuotes(cards, source))!;
  expect(originalHeldQuotes(saved)).toBe(true);
  expect(Object.isFrozen(saved)).toBe(true);
  for (const copy of [cards, parked.cards, [...saved], [...saved].reverse(), saved.slice(1), [saved[0], saved[0]], []]) {
    expect(originalHeldQuotes(copy)).toBe(false);
  }
  // The independent checks on restored cards still allow removing a card.
  expect(await verifyHeldQuotes(saved.slice(1), source)).toBe(true);
});

it('marks only completed manual holds and retains their proof across comments and parking', async () => {
  const base = board();
  const cards = [{ ...request }, { ...reply }];
  expect(canHoldQuotes(cards)).toBe(false);
  for (const card of cards) rememberQuoteOrigin(card, base);
  expect(canHoldQuotes(cards)).toBe(true);
  const saved = (await holdQuotes(cards, base))!;
  expect(cards.some(isHeldQuote)).toBe(false);
  expect(saved.every(isHeldQuote)).toBe(true);
  expect(saved).toEqual(cards);
  expect(await verifyHeldQuotes(saved, board())).toBe(true);
  expect(await verifyHeldQuotes(cards, board())).toBe(false);
  expect(await verifyHeldQuotes(JSON.parse(JSON.stringify(saved)), board())).toBe(false);
  const edit = { ...saved[1], commentDraft: 'Look here' };
  inheritQuoteOrigin(saved[1], edit);
  expect(canHoldQuotes([edit])).toBe(false);
  const next = { ...saved[1], comment: edit.commentDraft };
  inheritQuoteOrigin(edit, next);
  expect(await verifyHeldQuotes([next], board())).toBe(true);
  const again = parkQuotes([next], board())!;
  expect(again.cards[0].comment).toBe('Look here');
  expect(await verifyHeldQuotes(again.cards, board())).toBe(true);
  const other = { ...next, text: 'chapter' };
  inheritQuoteOrigin(next, other);
  expect(isHeldQuote(other)).toBe(false);
});

it('requires the original body, saved owner and unique live quoted turn, allowing unrelated streaming changes', async () => {
  const base = board();
  const card = { ...reply };
  rememberQuoteOrigin(card, base);
  const changed = board([user, assistantMessage(MESSAGE_ID_2, [textPart('Changed chapter 例🌲')])]);
  expect(await holdQuotes([card], changed)).toBeUndefined();
  const saved = (await holdQuotes([card], base))!;
  expect(await verifyHeldQuotes(saved, changed)).toBe(false);
  expect(await verifyHeldQuotes(saved, { ...base, workspacePath: 'C:/different' })).toBe(false);
  const turn = base.turns[0];
  expect(sameQuoteSources(saved, base, { ...base, turns: [turn, { ...turn, id: 'new' }] })).toBe(true);
  expect(sameQuoteSources(saved, base, { ...base, turns: [turn, turn] })).toBe(false);
  expect(sameQuoteSources(saved, base, board())).toBe(false);
  expect(sameQuoteSources(saved, base, { ...base, activeSession: session({ created_at: NOW + 1 }) })).toBe(false);
  vi.stubGlobal('crypto', {});
  expect(await holdQuotes([card], base)).toBeUndefined();
  expect(await verifyHeldQuotes(saved, base)).toBe(false);
});

const root = () => {
  const current = board();
  return { ...current, activeSessionId: current.activeSession.id };
};
const fileCard = (): MessageQuote => ({
  id: 'quote-3', role: 'file', turnId: '', messageId: null, detail: 'src/例.ts:12-13', text: '  const n = 3;\n    next(n);',
});

function annotate(card: MessageQuote) {
  for (const action of [{ type: 'open' }, { type: 'edit', text: '  Look 🌲  ' }, { type: 'save' }] as const) {
    const next = changeQuoteComment([card], card, action)[0];
    inheritQuoteOrigin(card, next);
    card = next;
  }
  return card;
}

it.each(['file', 'file-comment', 'review', 'review-comment'] as const)(
  'restores only the exact added %s text as a detached excerpt with no privileges', async role => {
    const source = root();
    const card = { ...fileCard(), role, token: 'unused', grant: { action: 'read' }, link: '/another' };
    expect(parkQuotes([card], source)).toBeUndefined();
    rememberAddedExcerpt(card, source);
    expect(parkQuotes([{ ...card }], source)).toBeUndefined();
    const live = annotate(card);
    expect(isDetachedExcerpt(live)).toBe(false);
    const saved = parkQuotes([live], source)!;
    const copy = saved.cards[0];
    expect(copy).toEqual({ ...fileCard(), role, comment: 'Look 🌲' });
    expect(Object.isFrozen(copy)).toBe(true);
    expect(isDetachedExcerpt(copy)).toBe(true);
    expect(isHeldQuote(copy)).toBe(true);
    expect(await verifyHeldQuotes([copy], root())).toBe(true);
    expect(await verifyHeldQuotes([{ ...copy }], root())).toBe(false);
    expect(await verifyParkedQuotes(JSON.parse(JSON.stringify(saved)), root())).toBe(false);
    expect(hasSourceQuote([copy], 'src/例.ts')).toBe(false);
    expect(sourceQuoteTarget(undefined, copy)).toBeUndefined();
    expect(reviewQuoteTarget(copy)).toBeUndefined();
    for (const replacement of [
      { workspacePath: 'C:/changed' }, { activeSessionId: SESSION_ID_2 },
      { activeSession: session({ created_at: NOW + 5 }) }, { activeSession: session({ parent_id: SESSION_ID_2 }) },
    ]) {
      expect(await verifyHeldQuotes([copy], { ...root(), ...replacement })).toBe(false);
      expect(parkQuotes([live], { ...root(), ...replacement })).toBeUndefined();
    }
    expect(await holdQuotes([live], source)).toEqual([copy]);
  });

it('observes existing source-specific limits, exact bodies, distinct labels and the complete set of quote proofs', async () => {
  const source = root();
  const file = { ...fileCard(), text: 'π'.repeat(MAX_FILE_CONTEXT_CHARS) };
  rememberAddedExcerpt(file, source);
  const next = { ...file, detail: 'src/second.ts:12-13', id: 'quote-4' };
  rememberAddedExcerpt(next, source);
  const message = { ...request };
  rememberQuoteOrigin(message, source);
  const mixed = (await holdQuotes([file, next, message], source))!;
  expect(mixed).toEqual([file, next, message]);
  expect(await verifyHeldQuotes(mixed, source)).toBe(true);
  const missing = { ...source, turns: [] };
  expect(await verifyHeldQuotes(mixed, missing)).toBe(false);
  expect(await verifyHeldQuotes(mixed.slice(0, 2), missing)).toBe(true);
  expect(sameQuoteSources(mixed, source, missing)).toBe(false);
  expect(sameQuoteSources(mixed.slice(0, 2), source, missing)).toBe(true);
  for (const invalid of [
    { text: file.text + '!' }, { role: 'terminal' }, { role: 'browser' }, { role: 'review', text: 'x'.repeat(1201) },
    { comment: 'not from this editor' }, { commentDraft: 'typing' }, { text: '/secret value' },
    { detail: '../invalid\nsource' }, { detail: 'source\u202espoof' }, { detail: undefined }, { turnId: 'not empty' },
  ] as Partial<MessageQuote>[]) {
    const unsafe = { ...fileCard(), ...invalid };
    rememberAddedExcerpt(unsafe, source);
    expect(parkQuotes([unsafe], source)).toBeUndefined();
  }
  for (const tamper of [
    { id: 'quote-2' }, { role: 'review' }, { messageId: MESSAGE_ID }, { text: 'modified' },
    { detail: 'different.ts' }, { comment: 'forged' },
  ] as Partial<MessageQuote>[]) {
    const original = fileCard();
    rememberAddedExcerpt(original, source);
    const changed = { ...original, ...tamper };
    inheritQuoteOrigin(original, changed);
    expect(canHoldQuotes([changed])).toBe(false);
    Object.assign(original, tamper);
    expect(parkQuotes([original], source)).toBeUndefined();
  }
});

it('retains exact internal filename spaces without trusting a collapsed replacement', async () => {
  const source = root();
  const detail = 'src/route  2\u00a0🦊.ts:12-13 (new)';
  const live = { ...fileCard(), role: 'review' as const, detail };
  rememberAddedExcerpt(live, source);
  const saved = parkQuotes([live], source)!;
  expect(saved.cards[0].detail).toBe(detail);
  expect(isDetachedExcerpt(saved.cards[0])).toBe(true);
  expect(await verifyParkedQuotes(saved, root())).toBe(true);
  live.detail = detail.replace(/\s+/g, ' ');
  expect(parkQuotes([live], source)).toBeUndefined();
});

it('requires a new Keep decision after a source signal, retry, comment edit, replacement or second recovery', async () => {
  const source = root();
  const card = fileCard();
  rememberAddedExcerpt(card, source);
  const quotes = (await holdQuotes([card], source))!;
  const sourceChecks: SourceQuoteChecks = new Map();
  const saved = vi.fn(() => ({ notes: [], blocked: false }));
  const savedReview = vi.fn(() => []);
  const initial = checkSourceQuotes({ board: source, sourceChecks, quotes, sourceComments: [] }, { saved, savedReview });
  expect(saved).not.toHaveBeenCalled();
  expect(savedReview).not.toHaveBeenCalled();
  expect(needsSourceReview(initial)).toBe(true);
  expect(sourceQuoteReview(initial.sourceChecks, quotes[0])?.message).toContain('Saved excerpt');
  expect(keepSourceQuote(initial, { ...quotes[0] })).toBe(initial);
  const confirmed = keepSourceQuote(initial, quotes[0]);
  expect(needsSourceReview(confirmed)).toBe(false);
  expect(checkSourceQuotes(confirmed)).toBe(confirmed);
  for (const changed of [
    { sourceChanged: true }, { externalReviewChange: true }, { retry: true }, { fileChanged: () => true },
  ]) expect(needsSourceReview(checkSourceQuotes(confirmed, changed))).toBe(true);
  const wrong = checkSourceQuotes({ ...confirmed, board: { ...source, activeSessionId: SESSION_ID_2 } });
  expect(sourceQuoteReview(wrong.sourceChecks, quotes[0])?.canKeep).toBe(false);
  const edited = annotate(quotes[0]);
  expect(isDetachedExcerpt(edited)).toBe(true);
  expect(await verifyHeldQuotes([edited], source)).toBe(true);
  expect(needsSourceReview(checkSourceQuotes({ ...confirmed, quotes: [edited] }))).toBe(true);
  const again = parkQuotes(quotes, source)!;
  expect(needsSourceReview(checkSourceQuotes({ ...confirmed, quotes: again.cards }))).toBe(true);
  expect(checkSourceQuotes({ ...confirmed, quotes: [] }).sourceChecks.size).toBe(0);
});
