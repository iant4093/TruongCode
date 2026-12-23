import { expect, it, vi } from 'vitest';
import { addMessageQuote, changeQuoteComment, composePromptWithQuotes, type MessageQuote } from '../lib/messageQuotes';
import {
  bindSourceQuote, checkSourceQuotes, hasSourceQuote, keepSourceQuote, needsSourceReview,
  sourceQuoteReview, sourceQuoteTarget, type SourceQuoteChecks,
} from '../lib/sourceCommentQuotes';
import type { StoredSourceComment } from '../lib/sourceComments';

const original: StoredSourceComment = {
  workspace: '/demo', session: 'chat', path: 'src/index.ts',
  first: 9, last: 12, fingerprint: 'a'.repeat(64), id: 'b'.repeat(32), body: 'Original',
};

function stage(note: StoredSourceComment = original) {
  const draft = {
    role: 'file-comment' as const, text: 'source\nComment: Original', detail: 'src/index.ts:9-12',
    turnId: '', messageId: null,
  };
  const board = {
    workspacePath: note.workspace, activeSessionId: note.session,
    activeSession: note.session ? { created_at: 7 } : null,
  };
  bindSourceQuote(draft, note, board.activeSession?.created_at);
  const { quotes } = addMessageQuote([], draft, { id: 'q1' });
  const sourceChecks: SourceQuoteChecks = new Map();
  return checkSourceQuotes({ board, quotes, sourceChecks, sourceComments: [note] });
}

it('binds only real File comments and never serializes a target or infers one from the quoted text', () => {
  const { quotes, sourceChecks } = stage();
  expect(hasSourceQuote(quotes, original.path)).toBe(true);
  const copy = JSON.parse(JSON.stringify(quotes)) as MessageQuote[];
  expect(hasSourceQuote(copy, original.path)).toBe(false);
  expect(sourceQuoteReview(sourceChecks, copy[0])).toBeNull();
  expect(sourceQuoteTarget(sourceChecks, copy[0])).toBeUndefined();
  expect(sourceQuoteTarget(sourceChecks, quotes[0])).toEqual({ note: original, checking: false });
  expect(JSON.stringify(quotes)).not.toContain(original.id);
  expect(JSON.stringify(quotes)).not.toContain(original.workspace);
  expect(composePromptWithQuotes('Ask', copy)).toBe(composePromptWithQuotes('Ask', quotes));
});

it.each([
  { workspacePath: '/other' }, { activeSessionId: 'other' }, { activeSession: { created_at: 8 } },
])('refuses Keep with a different chat owner %o', replacement => {
  const state = stage();
  const wrong = checkSourceQuotes({ ...state, board: { ...state.board, ...replacement } });
  expect(needsSourceReview(wrong)).toBe(true);
  expect(sourceQuoteReview(wrong.sourceChecks, wrong.quotes[0])?.canKeep).toBe(false);
  expect(keepSourceQuote(wrong, wrong.quotes[0])).toBe(wrong);
  expect(sourceQuoteTarget(wrong.sourceChecks, wrong.quotes[0])).toBeUndefined();
});

it.each([
  { first: 8 }, { last: 13 }, { body: 'Edited' }, { fingerprint: 'c'.repeat(64) },
  { id: 'd'.repeat(32) }, { path: 'different/index.ts' }, { workspace: '/secondary' }, { session: 'elsewhere' },
])('revokes stale authority for a changed source record %o and permits exact Undo', replacement => {
  const initial = stage();
  const q = initial.quotes[0];
  const stale = checkSourceQuotes({ ...initial, sourceComments: [{ ...original, ...replacement }] });
  expect(stale.quotes).toBe(initial.quotes);
  expect(needsSourceReview(stale)).toBe(true);
  expect(keepSourceQuote(stale, { ...q })).toBe(stale);
  const kept = keepSourceQuote(stale, q);
  expect(needsSourceReview(kept)).toBe(false);
  expect(kept.quotes).toBe(initial.quotes);
  expect(sourceQuoteTarget(kept.sourceChecks, q)).toBeUndefined();
  expect(checkSourceQuotes(kept)).toBe(kept);
  const undone = checkSourceQuotes({ ...kept, sourceComments: [{ ...original }] });
  expect(sourceQuoteReview(undone.sourceChecks, q)).toBeNull();
  const staleAgain = checkSourceQuotes({ ...undone, sourceComments: stale.sourceComments });
  expect(needsSourceReview(staleAgain)).toBe(true);
  expect(checkSourceQuotes({ ...kept, quotes: [] }).sourceChecks.size).toBe(0);
});

it('checks named records once per dispatch, skips anonymous ones and fails closed on blocked storage', () => {
  const state = stage();
  const saved = vi.fn(() => ({ notes: [{ ...original }, { ...original, id: 'e'.repeat(32) }], blocked: false }));
  expect(checkSourceQuotes(state, { saved })).toBe(state);
  const draft = stage({ ...original, session: null });
  expect(checkSourceQuotes(draft, { saved })).toBe(draft);
  expect(saved).toHaveBeenCalledOnce();
  const unavailable = checkSourceQuotes(state, { saved: () => { throw new Error('unavailable'); } });
  expect(needsSourceReview(unavailable)).toBe(true);
  const stale = checkSourceQuotes(state, { saved: () => ({ notes: [], blocked: true }) });
  expect(needsSourceReview(stale)).toBe(true);
  const kept = keepSourceQuote(stale, stale.quotes[0]);
  const changed = checkSourceQuotes(kept, { saved: () => ({ notes: [], blocked: false }) });
  expect(needsSourceReview(changed)).toBe(true);
});

it('never lets an older preview overrule a second change, matching watch event or newer digest', () => {
  const initial = stage();
  const q = initial.quotes[0];
  const preview = { path: original.path, digest: Promise.resolve(original.fingerprint) };
  const first = checkSourceQuotes(initial, { preview });
  expect(needsSourceReview(first)).toBe(true);
  expect(sourceQuoteTarget(first.sourceChecks, q)?.checking).toBe(true);
  expect(keepSourceQuote(first, q)).toBe(first);
  const second = { ...preview, digest: Promise.resolve('second') };
  const loading = checkSourceQuotes(first, { preview: second });
  const done = { preview: { ...preview, result: original.fingerprint } };
  expect(checkSourceQuotes(loading, done)).toBe(loading);
  expect(checkSourceQuotes(loading, { fileChanged: () => false })).toBe(loading);
  const watched = checkSourceQuotes(loading, { fileChanged: path => path === original.path });
  expect(checkSourceQuotes(watched, { preview: { ...second, result: original.fingerprint } })).toBe(watched);
  const kept = keepSourceQuote(watched, q);
  expect(sourceQuoteTarget(kept.sourceChecks, q)?.checking).toBe(false);
  expect(needsSourceReview(kept)).toBe(false);
  expect(needsSourceReview(checkSourceQuotes(kept, { fileChanged: () => true }))).toBe(true);
  expect(needsSourceReview(checkSourceQuotes(first, done))).toBe(false);
});

it('preserves the frozen comment when editing its separate note and requires another review on failed delivery', () => {
  const stale = checkSourceQuotes(stage(), { fileChanged: () => true });
  const kept = keepSourceQuote(stale, stale.quotes[0]);
  const edit = (quotes: readonly MessageQuote[], action: Parameters<typeof changeQuoteComment>[2]) =>
    changeQuoteComment(quotes, quotes[0], action);
  const started = edit(kept.quotes, { type: 'open' });
  const edited = edit(started, { type: 'edit', text: 'Separate note' });
  const changed = checkSourceQuotes({ ...kept, quotes: edit(edited, { type: 'save' }) });
  expect(needsSourceReview(changed)).toBe(true);
  const submitted = keepSourceQuote(changed, changed.quotes[0]);
  expect(needsSourceReview(submitted)).toBe(false);
  const restored = checkSourceQuotes(submitted, { retry: true });
  expect(needsSourceReview(restored)).toBe(true);
  expect(restored.quotes[0]).toMatchObject({ text: 'source\nComment: Original', comment: 'Separate note' });
});
