import { expect, it } from 'vitest';
import { MAX_TOTAL_ATTACHMENT_BYTES, type PendingDocument } from '../lib/attachments';
import { MAX_DRAFT_LENGTH } from '../lib/drafts';
import { MAX_QUOTE_COMMENT_CHARS } from '../lib/messageQuotes';
import {
  changedInputs, composerEmpty, keepRejectedDraft, ownsRejectedDraft, rejectedDraft,
  sameSubmission, type ComposerState,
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
