import { afterEach, expect, it, vi } from 'vitest';
import { buildTurnsFromMessages } from '../lib/ledger';
import { capQuoteText, type MessageQuote } from '../lib/messageQuotes';
import {
  canHoldQuotes, holdQuotes, inheritQuoteOrigin, isHeldQuote, parkQuotes, rememberQuoteOrigin,
  sameQuoteSources, verifyHeldQuotes, verifyParkedQuotes,
} from '../lib/parkedQuotes';
import {
  assistantMessage, MESSAGE_ID, MESSAGE_ID_2, NOW, reasoningPart, SESSION_ID_2, session,
  textPart, userMessage,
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
