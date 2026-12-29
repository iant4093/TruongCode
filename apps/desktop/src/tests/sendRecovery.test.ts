import { expect, it } from 'vitest';
import { MAX_TOTAL_ATTACHMENT_BYTES, type PendingDocument } from '../lib/attachments';
import { MAX_DRAFT_LENGTH } from '../lib/drafts';
import { MAX_QUOTE_COMMENT_CHARS } from '../lib/messageQuotes';
import {
  appendedDraftText, changedInputs, composerEmpty, hasUnsent, keepRejectedDraft, MAX_UNSENT_MESSAGES, MAX_UNSENT_MEDIA_BYTES,
  ownsRejectedDraft, recoveryFull, rejectedDraft, sameSubmission, type ComposerState,
} from '../lib/sendRecovery';

const composer: ComposerState = {
  board: { workspacePath: '/a', activeSessionId: 'first' },
  draft: '', pendingAttachments: [], quotes: [], composerOwner: 3, composerRevision: 20, attachmentRead: null,
};
const attachment: PendingDocument = {
  media_type: 'application/pdf', name: 'doc.pdf', size: 5, id: 'file', data: 'JVBERi0=',
};
const quote = { id: 'card', text: 'selected text', role: 'file' as const, turnId: '', messageId: null };

it('requires one completely empty composer, including reads and quoted context', () => {
  expect(composerEmpty(composer)).toBe(true);
  for (const edit of [
    { draft: ' ' }, { pendingAttachments: [attachment] }, { quotes: [quote] }, { attachmentRead: Symbol() },
  ]) {
    const changed = { ...composer, ...edit };
    expect(changedInputs(composer, changed)).toBe(true);
    expect(composerEmpty(changed)).toBe(false);
    expect(sameSubmission(composer, changed)).toBe(false);
  }
  expect(sameSubmission(composer, { ...composer, attachmentRead: Symbol() })).toBe(false);
  expect(sameSubmission(composer, { ...composer, composerRevision: 22 })).toBe(false);
  expect(sameSubmission(composer, { ...composer, composerOwner: 4 })).toBe(false);
});

it('ties explicit recovery to a root and workspace and fences anonymous draft replacement', () => {
  const failed = rejectedDraft(composer);
  const returned = { ...composer, composerOwner: 7, composerRevision: 43 };
  expect(ownsRejectedDraft(returned, failed)).toBe(true);
  expect(sameSubmission(composer, returned)).toBe(false);
  for (const change of [{ workspacePath: '/b' }, { activeSessionId: 'other' }]) {
    const next = { ...returned, board: { ...composer.board, ...change } };
    expect(ownsRejectedDraft(next, failed)).toBe(false);
  }
  const anonymous = { ...composer, board: { ...composer.board, activeSessionId: null } };
  expect(ownsRejectedDraft(anonymous, rejectedDraft(anonymous))).toBe(true);
  expect(ownsRejectedDraft({ ...anonymous, composerOwner: 7 }, rejectedDraft(anonymous))).toBe(false);
});

it('recovers saved comments within budget and never restores an unfinished editor', () => {
  const input = { ...composer, quotes: [{ ...quote, comment: 'Question' }] };
  const failed = rejectedDraft(input);
  expect(keepRejectedDraft(failed)).toBe(true);
  expect(failed.quotes[0]).toEqual(input.quotes[0]);
  expect(keepRejectedDraft({ ...failed, quotes: [{ ...quote, commentDraft: '' }] })).toBe(false);
  expect(keepRejectedDraft({
    ...failed, quotes: [{ ...quote, comment: 'X'.repeat(MAX_QUOTE_COMMENT_CHARS + 1) }],
  })).toBe(false);
  expect(sameSubmission(input, { ...input, quotes: [{ ...quote, comment: 'Updated' }] })).toBe(false);
});

it('retains one bounded payload without transcript, expanded prompt, access or service tier', () => {
  const data = { ...composer, draft: '/ask original', pendingAttachments: [attachment], quotes: [quote],
    fast: true, access: 'all', expanded: 'expanded secret', board: { ...composer.board, turns: ['private'] } };
  const failed = rejectedDraft(data);
  expect(failed).toEqual({ ...composer.board, composerOwner: 3, draft: '/ask original',
    pendingAttachments: [attachment], quotes: [quote] });
  expect(keepRejectedDraft(failed)).toBe(true);
  expect(keepRejectedDraft({ ...failed, draft: 'a'.repeat(MAX_DRAFT_LENGTH + 1) })).toBe(false);
  expect(keepRejectedDraft({ ...failed, pendingAttachments: [
    { ...attachment, size: MAX_TOTAL_ATTACHMENT_BYTES }, attachment,
  ] })).toBe(false);
  expect(keepRejectedDraft({ ...failed, quotes: [quote, quote, quote, quote] })).toBe(false);
});

it('accounts for every chat when reserving recovery capacity and admits the exact count and byte limits', () => {
  const text = rejectedDraft({ ...composer, draft: 'Same draft' });
  const full = { ...text, pendingAttachments: [{ ...attachment, size: MAX_TOTAL_ATTACHMENT_BYTES }] };
  expect(MAX_UNSENT_MEDIA_BYTES).toBe(40 * 1024 * 1024);
  expect(MAX_UNSENT_MESSAGES).toBe(8);
  expect(recoveryFull(Array(MAX_UNSENT_MESSAGES - 1).fill(text), text)).toBe(false);
  expect(recoveryFull(Array(MAX_UNSENT_MESSAGES).fill(text), text)).toBe(true);
  const other = { ...full, activeSessionId: 'other', workspacePath: '/b' };
  expect(recoveryFull([full], other)).toBe(false);
  expect(recoveryFull([full, other], { pendingAttachments: [attachment] })).toBe(true);
  expect(recoveryFull([full, other], text)).toBe(false);
  for (const size of [-1, Number.NaN, Infinity, 1.5]) {
    expect(keepRejectedDraft({ ...text, pendingAttachments: [{ ...attachment, size }] })).toBe(false);
  }
});

it('does not block another chat, generation, or workspace with a hidden unsent message', () => {
  const current = { ...composer, board: { ...composer.board, activeSession: { created_at: 7 } } };
  const rejected = [{ ...rejectedDraft(current), sequence: 1 }];
  expect(hasUnsent({ ...current, rejected })).toBe(true);
  expect(hasUnsent({ ...current, composerOwner: 5, rejected })).toBe(true);
  for (const mismatch of [{ activeSession: { created_at: 8 } }, { workspacePath: '/new' }, { activeSessionId: 'other' }]) {
    expect(hasUnsent({ ...current, board: { ...current.board, ...mismatch }, rejected })).toBe(false);
  }
});

it('appends held words as a new paragraph and preserves a files-only destination exactly', () => {
  const held = { ...rejectedDraft(composer), heldForReview: true as const, sessionCreatedAt: 12,
    pendingAttachments: [attachment], sequence: 8, draft: '  inspect 🍋\n' };
  const prefix = ' 🐈 Look here \t\n';
  expect(appendedDraftText(prefix, held)).toBe(' 🐈 Look here\n\n  inspect 🍋\n');
  for (const draft of ['', ' \t\n']) expect(appendedDraftText(prefix, { ...held, draft })).toBe(prefix);
  const full = 'x'.repeat(MAX_DRAFT_LENGTH - held.draft.length - 2);
  expect(appendedDraftText(full, held)).toHaveLength(MAX_DRAFT_LENGTH);
  expect(appendedDraftText(full + 'x', held)).toBeUndefined();
  expect(appendedDraftText('x'.repeat(MAX_DRAFT_LENGTH) + ' ', held)).toBeUndefined();
});

it('excludes commands, protected text, generated prompts and unverified rows on either side', () => {
  const held = { ...rejectedDraft(composer), heldForReview: true as const, sessionCreatedAt: 12,
    pendingAttachments: [attachment], sequence: 8, draft: 'Confirm' };
  for (const draft of [
    ' !whoami', '\u200d/inspect', '\u200c!echo', '\u200d', '\t/secret', '/custom', 'token: private',
    '[attachment 1 of 2, PDF]', '<system>text</system>', 'broken \ud800', 'Local file "doc.pdf"',
  ]) {
    expect(appendedDraftText(draft, held)).toBeUndefined();
    expect(appendedDraftText('draft', { ...held, draft })).toBeUndefined();
  }
  for (const empty of ['', '  \n']) expect(appendedDraftText(empty, held)).toBeUndefined();
  for (const changes of [
    { pendingAttachments: [] }, { heldForReview: undefined }, { activeSessionId: null },
    { sessionCreatedAt: undefined }, { pendingAttachments: [{ ...attachment, size: MAX_TOTAL_ATTACHMENT_BYTES + 1 }] },
    { quotes: [{ ...quote, commentDraft: 'still editing' }] },
  ]) expect(appendedDraftText('draft', { ...held, ...changes })).toBeUndefined();
});
