import { useLayoutEffect, useRef, type RefObject } from 'react';
import type { ReviewFile, SessionReview } from '../contract';
import {
  decodeReviewComments, REVIEW_COMMENTS_STORAGE_KEY, REVIEW_COMMENTS_LEGACY_STORAGE_KEY, reviewAnchorKey,
  reviewCommentLineLabel, type ResolvedReviewComment, type ReviewAnchorLine, type ReviewComment,
} from './reviewComments';
import { sameCommentRows } from './reviewCommentStorage';
import { draftThread, type ReviewCaret, type ReviewComposerState } from './reviewDraftUndo';
import { reviewLocation, uniqueReviewFile, validReviewOwner, type ReviewOwner, type ReviewView } from './reviewFileMemory';
import { indexReviewRanges } from './reviewRanges';
import { reviewUsesBase } from './review';

export const MAX_REVIEW_DRAFTS = 24;
// Leave room for normal over-limit validation and edits before save.
export const MAX_REVIEW_DRAFT_LENGTH = 64 * 1024;

export interface ReviewDraftFrame {
  view: ReviewView;
  native: boolean;
  single: boolean;
  review: SessionReview;
  file: ReviewFile;
  displayDiff: string;
  comments: ReviewComment[];
  resolved: ResolvedReviewComment[];
  anchors: ReviewAnchorLine[];
}

type Identity = Pick<ReviewComposerState, 'mode' | 'commentId' | 'parentId' | 'replyToId' | 'targetKey'>;

/** Keep the user's words, never the approved patch, line text, saved comments,
 * DOM references, event handlers or authority to read the file again. */
export type ReviewDraft = Identity & {
  owner: ReviewOwner;
  source: ReviewView['source'];
  base: string | null;
  whitespace: boolean;
  single: boolean;
  path: string;
  line: number;
  endLine?: number;
  side: ReviewAnchorLine['side'];
  body: string;
  caret: ReviewCaret;
  proof: { value: string | null };
};

export type ReviewDraftMemory = { entries: readonly ReviewDraft[] };

export function belongsTo(draft: ReviewDraft, owner: ReviewOwner) {
  return owner.sessionId === draft.owner.sessionId && owner.workspace === draft.owner.workspace &&
    owner.createdAt === draft.owner.createdAt;
}

export function forgetDraft(memory: ReviewDraftMemory, draft: ReviewDraft) {
  memory.entries = memory.entries.filter(row => row !== draft);
}

function hex(bytes: ArrayBuffer) {
  return Array.from(new Uint8Array(bytes), byte => byte.toString(16).padStart(2, '0')).join('');
}

/** The ticket changes with every approval. Bind to the actual current file
 * and comparison, including extra context lines and the entire edited thread.
 * Only compute on the first edit and a possible return, never per keystroke. */
function revision(frame: ReviewDraftFrame, editor: Identity): Promise<string | null> {
  const { view, review, file, native, single, displayDiff, comments } = frame;
  const place = reviewLocation(view, review, true);
  if (!place || uniqueReviewFile(review, file.path) !== file ||
      file.binary || file.truncated || !file.diff || review.totals.truncated) return Promise.resolve(null);
  try {
    const values = [
      place.key, native, single, review.current_branch, review.baseline?.snapshot_id, review.baseline?.created_at,
      file.path, file.old_path, file.status, file.diff, file.diff === displayDiff ? null : displayDiff,
      draftThread(editor, comments).map(row => Object.entries(row).sort(([a], [b]) => a < b ? -1 : 1)),
    ];
    const bytes = new TextEncoder().encode(JSON.stringify(values));
    return crypto.subtle.digest('SHA-256', bytes).then(hex, () => null);
  } catch {
    return Promise.resolve(null);
  }
}

// A very quick return can finish the second digest before the first.
// Keep in-flight work separate from the window's draft data.
const pending = new WeakMap<ReviewDraft['proof'], Promise<string | null>>();

function recordProof(proof: ReviewDraft['proof'], result: Promise<string | null>) {
  pending.set(proof, result);
  void result.then(value => {
    proof.value = value;
    pending.delete(proof);
  });
}

export function saveDraft(memory: ReviewDraftMemory, previous: ReviewDraft | null,
  frame: ReviewDraftFrame, editor: ReviewComposerState, caret: ReviewCaret): ReviewDraft | null {
  const { mode, commentId, parentId, replyToId, targetKey, body } = editor;
  const { owner, source } = frame.view;
  const { path } = frame.file;
  const line = editor.anchor ?? frame.comments.find(row => row.id === (commentId ?? parentId));
  if (!line || !validReviewOwner(owner) || body.length > MAX_REVIEW_DRAFT_LENGTH ||
      (previous ? !memory.entries.includes(previous) || !belongsTo(previous, owner) ||
        previous.path !== path || previous.source !== source || previous.single !== frame.single ||
        previous.mode !== mode || previous.commentId !== commentId || previous.parentId !== parentId ||
        previous.replyToId !== replyToId || previous.targetKey !== targetKey
        : memory.entries.length >= MAX_REVIEW_DRAFTS)) return null;
  const proof = previous?.proof ?? { value: null };
  if (!previous) recordProof(proof, revision(frame, editor));
  const base = frame.review.base;
  const row: ReviewDraft = {
    owner, source, path, single: frame.single, mode, commentId, parentId, replyToId, targetKey, body, caret,
    base: reviewUsesBase(source) && base && base.length <= 1024 ? base : null,
    whitespace: frame.view.whitespace,
    proof, side: line.side, line: line.line, endLine: line.endLine,
  };
  memory.entries = [row, ...memory.entries.filter(item => item !== previous)];
  return row;
}

export async function canResume(draft: ReviewDraft, frame: ReviewDraftFrame) {
  if (!belongsTo(draft, frame.view.owner) || draft.path !== frame.file.path ||
      draft.source !== frame.view.source || draft.single !== frame.single) return false;
  const [current, original] = await Promise.all([
    revision(frame, draft), pending.get(draft.proof) ?? draft.proof.value,
  ]);
  return current !== null && original === current;
}

/** Only rebuild an editor from the freshly matched frame. Also re-read
 * storage at the gesture: a cross-window event can still be pending. */
export function restoreDraft(draft: ReviewDraft, frame: ReviewDraftFrame): ReviewComposerState | null {
  const { mode, commentId, parentId, replyToId, targetKey, body, side, line, endLine } = draft;
  const identity = { mode, commentId, parentId, replyToId, targetKey, body, error: '' };
  if (mode === 'new') {
    const anchor = indexReviewRanges(frame.anchors)(reviewAnchorKey(side, line), reviewAnchorKey(side, endLine ?? line));
    if (!anchor || anchor === 'limit') return null;
    return { ...identity, anchor, detailLabel: reviewCommentLineLabel(anchor) };
  }
  const target = frame.resolved.find(row => row.comment.id === (commentId ?? replyToId));
  if (!target || target.rootId !== (parentId ?? commentId)) return null;
  try {
    const current = decodeReviewComments(localStorage.getItem(REVIEW_COMMENTS_STORAGE_KEY) ??
      localStorage.getItem(REVIEW_COMMENTS_LEGACY_STORAGE_KEY));
    if (current.blocked || !current.comments ||
        !sameCommentRows(draftThread(draft, frame.comments), draftThread(draft, current.comments))) return null;
  } catch { return null; }
  const anchor = mode === 'edit' && !parentId ? target.anchor : null;
  return { ...identity, anchor, detailLabel: reviewCommentLineLabel(target.comment) };
}

function position(node: HTMLTextAreaElement): ReviewCaret {
  const { selectionStart, selectionEnd, selectionDirection, scrollTop } = node;
  return { selectionStart, selectionEnd, selectionDirection, scrollTop };
}

/** A discrete input event and a navigation can precede the same render.
 * Park each edit immediately. Leaving the tab only detaches the editor. */
export function useReviewDraftMemory(memory: ReviewDraftMemory | undefined,
  frame: ReviewDraftFrame | null, editor: ReviewComposerState | null,
  input: RefObject<HTMLTextAreaElement | null>) {
  const active = useRef<ReviewDraft | null>(null);

  function rememberCaret(node: HTMLTextAreaElement) {
    const row = active.current;
    if (!row || node.value !== row.body) return;
    const caret = position(node);
    // The dock can detach its textarea before the layout cleanup. Both
    // browser engines report zero for scrollTop once it has no layout.
    if (!node.isConnected || node.closest('[hidden]')) caret.scrollTop = row.caret.scrollTop;
    row.caret = caret;
  }

  useLayoutEffect(() => {
    if (!editor) active.current = null;
    const node = input.current;
    return () => { if (node) rememberCaret(node); };
  }, [editor, input]);

  function clear() {
    if (memory && active.current) forgetDraft(memory, active.current);
    active.current = null;
  }

  function keep(next: ReviewComposerState): string | null {
    if (!memory) return null;
    if (next.body.length > MAX_REVIEW_DRAFT_LENGTH) return 'That edit is too large. Try a shorter comment.';
    if (!next.body.trim() || (next.mode === 'edit' &&
      frame?.comments.find(row => row.id === next.commentId)?.body === next.body)) {
      clear();
      return null;
    }
    const node = input.current;
    const caret = node ? position(node) : {
      selectionStart: next.body.length, selectionEnd: next.body.length, selectionDirection: 'none' as const, scrollTop: 0,
    };
    const row = frame && saveDraft(memory, active.current, frame, next, caret);
    if (!row) return 'This review is no longer available. Reopen Review before editing.';
    active.current = row;
    return null;
  }

  function resume(row: ReviewDraft) {
    if (active.current || !memory?.entries.includes(row)) return false;
    active.current = row;
    return true;
  }

  return { clear, keep, rememberCaret, resume, current: () => active.current };
}
