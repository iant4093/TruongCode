import { useEffect, useLayoutEffect, useRef, useState, type RefObject } from 'react';
import { reviewThreadRootId, type ReviewAnchorLine, type ReviewComment } from './reviewComments';
import { sameCommentRows } from './reviewCommentStorage';

/** Inline comment composer state (new comment or edit of an existing one). */
export interface ReviewComposerState {
  mode: 'new' | 'edit' | 'reply';
  /** Row anchor for new comments and anchored edits; `null` for detached edits. */
  anchor: ReviewAnchorLine | null;
  /** Where the composer renders: the anchor key or `detached:<commentId>`. */
  targetKey: string;
  commentId: string | null;
  /** T97 reply mode: comment being replied to (root or reply). */
  replyToId: string | null;
  /** T97 reply mode: root thread the reply attaches to (`reply:<rootId>` key). */
  parentId: string | null;
  /** Human `path:line` (original anchor for edits) shown in the composer head. */
  detailLabel: string;
  /** Invalid extension leaves the original target and text untouched. */
  rangeHint?: string;
  body: string;
  /** Validation error from the last save attempt (cleared on edit). */
  error: string;
}

type Caret = Pick<HTMLTextAreaElement, 'selectionStart' | 'selectionEnd' | 'selectionDirection' | 'scrollTop'>;
interface Discarded {
  owner: object;
  draft: ReviewComposerState;
  thread: ReviewComment[];
  caret: Caret | null;
  until: number;
}

const UNDO_MS = 20_000;

function draftThread(draft: ReviewComposerState, comments: ReviewComment[]) {
  const root = draft.parentId ?? draft.commentId;
  return root === null ? [] : comments.filter(row => reviewThreadRootId(row) === root);
}

/** A single short-lived opportunity to reopen the exact editor. Keep the
 * unsaved text out of storage and the global toast/undo history. */
export function useReviewDraftUndo(
  owner: object | null,
  editor: ReviewComposerState | null,
  comments: ReviewComment[],
  input: RefObject<HTMLTextAreaElement | null>,
) {
  const [saved, setSaved] = useState<Discarded | null>(null);
  const caret = useRef<Caret | null>(null);
  const dirty = !!editor && !!editor.body.trim() &&
    (editor.mode !== 'edit' || editor.body !== comments.find(row => row.id === editor.commentId)?.body);
  const current = !!saved && !editor && owner === saved.owner &&
    sameCommentRows(saved.thread, draftThread(saved.draft, comments));

  // Retire immediately on a different file, owner, edit or thread. Switching
  // back must never make an old action available again.
  useLayoutEffect(() => {
    if (saved && !current) setSaved(null);
  }, [saved, current]);

  useEffect(() => {
    if (!saved) return;
    const timer = window.setTimeout(() => setSaved(null), Math.max(0, saved.until - Date.now()));
    return () => window.clearTimeout(timer);
  }, [saved]);

  // New editors start at the end. Undo also restores a backwards selection
  // and reveals the editor if the user scrolled away before choosing Undo.
  useEffect(() => {
    const selection = caret.current;
    caret.current = null;
    const node = input.current;
    if (!node) return;
    node.focus({ preventScroll: !selection });
    const end = node.value.length;
    node.setSelectionRange?.(selection?.selectionStart ?? end, selection?.selectionEnd ?? end,
      selection?.selectionDirection);
    if (selection) node.scrollTop = selection.scrollTop;
  }, [editor?.targetKey, editor?.mode, editor?.commentId, input]);

  function remember() {
    if (!owner || !dirty || !editor) return;
    const node = input.current;
    setSaved({
      owner, draft: editor, thread: draftThread(editor, comments), until: Date.now() + UNDO_MS,
      caret: node && {
        selectionStart: node.selectionStart, selectionEnd: node.selectionEnd,
        selectionDirection: node.selectionDirection, scrollTop: node.scrollTop,
      },
    });
  }

  function undo() {
    setSaved(null);
    if (!current || !saved || Date.now() >= saved.until) return null;
    caret.current = saved.caret;
    return saved.draft;
  }

  return { dirty, remember, undo: current ? undo : null };
}
