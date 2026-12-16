// T30 — session-wide Review pane (T68 adds Session / Uncommitted / Branch
// sources; T72 hosts it as the **Review** tab of the unified Workspace dock).
//
// A read-only right-hand workbench tool: the active session's
// changed files (earliest snapshot baseline → current workspace, scoped to the
// union of that session's recorded snapshot paths) grouped as Modified / Added
// / Deleted, with the selected file's bounded unified diff below. Every
// rendering rule (grouping, summary, selection, shortcut) lives in
// `lib/review.ts`; fetching is one read-only `review_changes` invoke.
//
// T68: the source selector switches between `Session` (default snapshot
// review), `Uncommitted` (Git working tree vs HEAD) and `Branch` (working tree
// vs the merge base of a base ref and HEAD, with a compact base picker). Source
// and base are remembered only while the drawer stays open and reset on close,
// reopen or a session switch. Non-Git workspaces disable the Git sources with a
// short note; a Git repo with no base disables Branch.
//
// T49: a passage selected inside the diff pane can be quoted into the composer
// — via the shared floating Quote button (`QuoteSelectionPopover`) or the
// toolbar `Quote selection` action (enabled while a diff selection exists) —
// as `Review · <path>`. Review keyboard navigation/scroll/copy stay unchanged.
//
// T72: the dock owns the tab strip, close control and width. This component
// contributes a compact toolbar (source selector + summary + Quote / Refresh /
// Expand actions) and the file-list/diff body. Expand is controlled by App so
// the whole dock can fill the workbench body; `expanded`/`onExpandedChange`
// are optional (uncontrolled fallback) so the component remains testable in
// isolation. The dock is the only close affordance; `onClose` is still called
// by Escape and by the dock's close button through App.
//
// T77: inline review line comments. Every diff line gets a quiet comment
// button in the gutter; comments render as a chronological thread under the
// line (multiple per line allowed), with an inline composer for add/edit, an
// inline delete confirmation, and `Send to chat` reusing the T46/T49 quote
// pipeline (`Review comment · path:line`). Comments are local-only per
// workspace (validated/bounded localStorage), survive reload/reopen/session and
// source switches, and are flagged `changed` / `moved` / detached when the
// diff no longer matches the anchored line text. The pure model lives in
// `lib/reviewComments.ts`; the diff renderer is `ReviewDiff.tsx`.
//
// T92: the Review diff gets lazy Shiki syntax highlighting (ReviewDiff +
// `lib/reviewHighlight.ts`), per-file collapse/expand (state lives here per
// file path; reset on close/reopen/source/session switches, not persisted),
// and Copy patch / Copy file patch / Export patch (save dialog → host
// `export_review_patch` re-reads the review and writes a real unified patch
// atomically; `lib/reviewPatch.ts` mirrors the assembly for clipboard copies).
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  AlertTriangle,
  ChevronDown,
  ChevronRight,
  ChevronsDownUp,
  ChevronsUpDown,
  ClipboardCopy,
  Copy,
  Download,
  FileDiff,
  FileMinus,
  FilePen,
  FilePlus,
  GitBranch,
  Maximize2,
  MessageSquare,
  Minimize2,
  Quote as QuoteIcon,
  RefreshCw,
} from 'lucide-react';
import {
  exportReviewPatch,
  pickReviewPatchPath,
  reviewChanges,
  type ReviewFileStatus,
  type ReviewSource,
  type SessionReview,
} from '../contract';
import {
  describeReviewError,
  edgeReviewPath,
  flattenReviewFiles,
  groupReviewFiles,
  nextReviewPath,
  REVIEW_SOURCE_LABELS,
  REVIEW_SOURCE_TITLES,
  REVIEW_SOURCES,
  reviewBaseOptions,
  reviewEmptyMessage,
  reviewSourceAvailability,
  reviewStatusLabel,
  reviewSummary,
  selectedReviewBase,
} from '../lib/review';
import {
  buildReviewPatch,
  defaultReviewPatchPath,
  reviewPatchCopiedToast,
  reviewPatchSavedToast,
} from '../lib/reviewPatch';
import { copyToClipboard } from '../lib/clipboard';
import { emitToast } from '../lib/toastBus';
import { QUOTE_COPY, type QuoteDraft } from '../lib/messageQuotes';
import {
  clearTranscriptSelection,
  resolveReviewQuoteSelection,
  type ReviewSelectionQuote,
} from '../lib/messageQuotesDom';
import {
  addReviewComment,
  buildReviewAnchors,
  commentsForWorkspace,
  countCommentsForPath,
  detachedReviewComments,
  editReviewComment,
  formatReviewCommentTime,
  formatReviewCommentTimestamp,
  loadReviewComments,
  MAX_REVIEW_COMMENT_BODY,
  nextReviewCommentId,
  normalizeCommentPath,
  removeReviewComment,
  resolveReviewComments,
  REVIEW_COMMENT_ERRORS,
  reviewCommentBodyLength,
  reviewCommentCountLabel,
  reviewCommentLineLabel,
  reviewCommentQuoteDraft,
  reviewCommentStatusLabel,
  saveReviewComments,
  type ResolvedReviewComment,
  type ReviewAnchorLine,
  type ReviewComment,
} from '../lib/reviewComments';
import { ReviewDiff } from './ReviewDiff';
import { NoticeBanner } from './Notice';
import { Spinner } from './ui';

export interface ReviewPanelProps {
  /** Whether the Review tab is showing (kept mounted; hidden while inactive). */
  open: boolean;
  /** Active workspace session; `null` on a fresh draft thread. */
  sessionId: string | null;
  /**
   * T77: workspace whose comments are shown. Comments are local-only and
   * scoped per workspace path; switching workspaces filters the store.
   */
  workspacePath?: string;
  /** Bumped by the shell after undo / a finished turn so an open review refreshes. */
  refreshKey: number;
  onClose: () => void;
  /** T49: add the selected diff passage to the composer's quote cards. */
  onQuote: (draft: QuoteDraft) => void;
  /** T72: controlled Review expansion (the dock fills the workbench body). */
  expanded?: boolean;
  onExpandedChange?: (expanded: boolean) => void;
  /** T72: changed-file count for the dock tab badge (`null` when unknown/empty). */
  onCountChange?: (count: number | null) => void;
}

type ReviewPhase = 'idle' | 'loading' | 'ready' | 'error';

/** Inline comment composer state (new comment or edit of an existing one). */
interface ReviewComposerState {
  mode: 'new' | 'edit';
  /** Row anchor for new comments and anchored edits; `null` for detached edits. */
  anchor: ReviewAnchorLine | null;
  /** Where the composer renders: the anchor key or `detached:<commentId>`. */
  targetKey: string;
  commentId: string | null;
  /** Human `path:line` (original anchor for edits) shown in the composer head. */
  detailLabel: string;
  body: string;
  /** Validation error from the last save attempt (cleared on edit). */
  error: string;
}

const STATUS_MARK: Record<ReviewFileStatus, string> = {
  modified: 'M',
  added: 'A',
  deleted: 'D',
  renamed: 'R',
};

const GROUP_ICONS: Record<ReviewFileStatus, typeof FilePen> = {
  modified: FilePen,
  added: FilePlus,
  deleted: FileMinus,
  renamed: FilePen,
};

export function ReviewPanel({
  open,
  sessionId,
  workspacePath,
  refreshKey,
  onClose,
  onQuote,
  expanded: controlledExpanded,
  onExpandedChange,
  onCountChange,
}: ReviewPanelProps) {
  const [phase, setPhase] = useState<ReviewPhase>('idle');
  const [review, setReview] = useState<SessionReview | null>(null);
  const [error, setError] = useState('');
  const [selectedPath, setSelectedPath] = useState<string | null>(null);
  // T68: source + explicit base are per-open-drawer state; reset on close,
  // reopen and session change (default: Session / automatic base).
  const [source, setSource] = useState<ReviewSource>('session');
  const [base, setBase] = useState<string | null>(null);
  // T77: all local review comments (every workspace) + per-workspace view.
  const workspace = workspacePath ?? '';
  const [allComments, setAllComments] = useState<ReviewComment[]>(() =>
    loadReviewComments(),
  );
  const allCommentsRef = useRef<ReviewComment[]>(allComments);
  const workspaceComments = useMemo(
    () => commentsForWorkspace(allComments, workspace),
    [allComments, workspace],
  );
  const [storageWarning, setStorageWarning] = useState(false);
  const [showComments, setShowComments] = useState(true);
  const [composer, setComposer] = useState<ReviewComposerState | null>(null);
  const [confirmDeleteId, setConfirmDeleteId] = useState<string | null>(null);
  // T92: per-file collapse state (file paths whose diff body is collapsed).
  // In-memory only: resets on close/reopen, session/workspace/source/base
  // switches; a refresh keeps the collapsed state for files still present.
  // Default is expanded for every file.
  const [collapsedPaths, setCollapsedPaths] = useState<ReadonlySet<string>>(
    () => new Set<string>(),
  );
  // T92: export patch in flight (save dialog + host write); disables the
  // export buttons and shows the busy indicator.
  const [patchBusy, setPatchBusy] = useState(false);
  const patchBusyRef = useRef(false);
  const [focusRequest, setFocusRequest] = useState<
    | { kind: 'line'; key: string }
    | { kind: 'comment'; commentId: string; action: string }
    | null
  >(null);
  const panelRef = useRef<HTMLElement | null>(null);
  const textareaRef = useRef<HTMLTextAreaElement | null>(null);
  const cancelDeleteRef = useRef<HTMLButtonElement | null>(null);
  // T61: Review can temporarily take the full workbench width so long paths and
  // wide diffs are readable. T72 controls this from App (the dock itself gets
  // the `is-expanded` width); the local state keeps standalone renders working.
  const [uncontrolledExpanded, setUncontrolledExpanded] = useState(false);
  const expanded = controlledExpanded ?? uncontrolledExpanded;
  const onExpandedChangeRef = useRef(onExpandedChange);
  onExpandedChangeRef.current = onExpandedChange;
  const changeExpanded = useCallback((next: boolean) => {
    setUncontrolledExpanded(next);
    onExpandedChangeRef.current?.(next);
  }, []);
  const onCountChangeRef = useRef(onCountChange);
  onCountChangeRef.current = onCountChange;
  const [selectionQuote, setSelectionQuote] = useState<ReviewSelectionQuote | null>(null);
  const [reloadKey, setReloadKey] = useState(0);
  const requestRef = useRef(0);
  const listRef = useRef<HTMLDivElement | null>(null);
  const diffRef = useRef<HTMLDivElement | null>(null);

  // A different session starts from its own first changed file and the default
  // Session source, and leaves the full-width state (T61 reset).
  useEffect(() => {
    setSelectedPath(null);
    changeExpanded(false);
    setSource('session');
    setBase(null);
    // T77: unsaved composer / pending delete belong to the old scope; comments
    // themselves are workspace-scoped and filtered (never cleared) on switch.
    setComposer(null);
    setConfirmDeleteId(null);
    setShowComments(true);
    setCollapsedPaths(new Set<string>());
    setPatchBusy(false);
  }, [sessionId, workspace, changeExpanded]);

  // Reopening the tab starts fresh; closing (dock closed, tab switched or
  // session changed) drops the old selection, source, base and expansion.
  useEffect(() => {
    if (!open) {
      setSelectedPath(null);
      changeExpanded(false);
      setSource('session');
      setBase(null);
      setComposer(null);
      setConfirmDeleteId(null);
      setCollapsedPaths(new Set<string>());
      setPatchBusy(false);
    }
  }, [open, changeExpanded]);

  // Switching source or base starts at the new source's first file.
  useEffect(() => {
    setSelectedPath(null);
    setComposer(null);
    setConfirmDeleteId(null);
    setCollapsedPaths(new Set<string>());
    setPatchBusy(false);
  }, [source, base]);

  // Switching files drops any half-written composer / delete confirmation so a
  // draft can never be saved against the wrong file.
  useEffect(() => {
    setComposer(null);
    setConfirmDeleteId(null);
  }, [selectedPath]);

  // Fetch whenever the drawer opens, the session changes, the source/base
  // changes, or the shell asks for a refresh. Stale responses (quick session
  // switches, repeated refreshes, rapid source switches) are dropped by the
  // request sequence.
  useEffect(() => {
    if (!open) return;
    const sequence = requestRef.current + 1;
    requestRef.current = sequence;
    if (source === 'session' && sessionId === null) {
      setReview(null);
      setError('');
      setPhase('ready');
      setSelectedPath(null);
      return;
    }
    let cancelled = false;
    setPhase('loading');
    setError('');
    reviewChanges(source, source === 'branch' ? base : null, sessionId)
      .then((next) => {
        if (cancelled || requestRef.current !== sequence) return;
        setReview(next);
        setPhase('ready');
        setSelectedPath((previous) => {
          const flat = flattenReviewFiles(next.files);
          return previous !== null && flat.some((file) => file.path === previous)
            ? previous
            : (flat[0]?.path ?? null);
        });
      })
      .catch((reason: unknown) => {
        if (cancelled || requestRef.current !== sequence) return;
        setPhase('error');
        setError(describeReviewError(reason));
      });
    return () => {
      cancelled = true;
    };
  }, [open, sessionId, source, base, refreshKey, reloadKey, workspace]);

  // T72: surface the changed-file count for the dock's Review tab badge. The
  // last known count stays while a refetch is in flight; zero hides the badge.
  const changedFileCount = review !== null ? review.files.length : null;
  useEffect(() => {
    onCountChangeRef.current?.(changedFileCount);
  }, [changedFileCount]);

  // T49: track a live selection inside the diff body so the header Quote
  // action enables only when there is something honest to quote. The shared
  // floating button resolves the same selection independently; both paths go
  // through `onQuote` → App's `handleAddQuote` (cap/dedupe/limit/compose).
  useEffect(() => {
    setSelectionQuote(null);
    if (!open) return undefined;
    const recompute = () => {
      const next = resolveReviewQuoteSelection();
      setSelectionQuote((previous) => {
        if (previous === null) return next;
        if (next === null) return null;
        return previous.role === next.role &&
          previous.text === next.text &&
          previous.turnId === next.turnId &&
          previous.messageId === next.messageId &&
          (previous.detail ?? '') === (next.detail ?? '')
          ? previous
          : next;
      });
    };
    document.addEventListener('selectionchange', recompute);
    return () => document.removeEventListener('selectionchange', recompute);
  }, [open, selectedPath]);

  const quoteSelectedDiff = useCallback(() => {
    const current = selectionQuote ?? resolveReviewQuoteSelection();
    if (current === null) return;
    onQuote({
      role: current.role,
      text: current.text,
      turnId: current.turnId,
      messageId: current.messageId,
      ...(current.detail !== undefined ? { detail: current.detail } : null),
    });
    clearTranscriptSelection();
    setSelectionQuote(null);
  }, [onQuote, selectionQuote]);

  const files = review?.files ?? [];
  const groups = useMemo(() => groupReviewFiles(files), [files]);
  const flat = useMemo(() => flattenReviewFiles(files), [files]);
  const selected = useMemo(
    () => flat.find((file) => file.path === selectedPath) ?? null,
    [flat, selectedPath],
  );
  const activeIndex = selected === null ? -1 : flat.findIndex((file) => file.path === selected.path);

  // --- T77: inline review comments -----------------------------------------
  // Anchors come from the selected file's real parsed diff; comments are
  // resolved against them (current / changed / moved / detached) on every
  // render so a refresh (undo, finished turn, source switch) re-evaluates
  // stale anchors instead of showing a comment on the wrong line.
  const selectedAnchors = useMemo(
    () =>
      selected === null
        ? []
        : buildReviewAnchors(selected.path, selected.old_path ?? null, selected.diff),
    [selected],
  );
  const resolvedComments = useMemo(
    () =>
      selected === null
        ? []
        : resolveReviewComments(workspaceComments, selected.path, selectedAnchors),
    [workspaceComments, selected, selectedAnchors],
  );
  const detachedComments = useMemo(
    () => detachedReviewComments(resolvedComments),
    [resolvedComments],
  );
  const fileCommentCounts = useMemo(() => {
    const counts = new Map<string, number>();
    for (const file of files) {
      counts.set(file.path, countCommentsForPath(workspaceComments, file.path));
    }
    return counts;
  }, [files, workspaceComments]);
  const workspaceCommentCount = workspaceComments.length;

  // --- T92: collapse state + patch builds ----------------------------------
  const collapsibleFiles = useMemo(
    () => files.filter((file) => !file.binary && file.diff.length > 0),
    [files],
  );
  const allCollapsed =
    collapsibleFiles.length > 0 &&
    collapsibleFiles.every((file) => collapsedPaths.has(file.path));
  const selectedCollapsible =
    selected !== null && !selected.binary && selected.diff.length > 0;
  const selectedCollapsed =
    selectedCollapsible && selected !== null && collapsedPaths.has(selected.path);
  // Patch assembly is pure and bounded by the review payload (≤512 KiB), so a
  // memoized build per review/selection is cheap and keeps buttons' disabled
  // states honest (`disabled` when there is nothing applicable to copy/export).
  const patchBuild = useMemo(() => buildReviewPatch(files), [files]);
  const filePatchBuild = useMemo(
    () => (selected === null ? null : buildReviewPatch([selected])),
    [selected],
  );
  const patchAvailable = patchBuild.text.length > 0;
  const filePatchAvailable = filePatchBuild !== null && filePatchBuild.text.length > 0;

  // Drop collapsed keys for files that disappeared after a refresh so a later
  // file with the same path always starts expanded again.
  useEffect(() => {
    setCollapsedPaths((previous) => {
      if (previous.size === 0) return previous;
      const present = new Set(files.map((file) => file.path));
      const next = new Set(Array.from(previous).filter((path) => present.has(path)));
      return next.size === previous.size ? previous : next;
    });
  }, [files]);

  const commitComments = useCallback((next: ReviewComment[]) => {
    allCommentsRef.current = next;
    setAllComments(next);
    // localStorage is best-effort: the comment still shows for this tab when
    // the write fails (quota/private mode) and a warning explains the limit.
    const saved = saveReviewComments(next);
    setStorageWarning(!saved);
  }, []);

  // Autofocus the composer textarea whenever a new composer target opens (and
  // when switching between add/edit on the same line).
  const composerTargetKey = composer?.targetKey ?? null;
  const composerMode = composer?.mode ?? null;
  useEffect(() => {
    if (composerTargetKey === null) return;
    const node = textareaRef.current;
    if (node === null) return;
    node.focus({ preventScroll: true });
    const end = node.value.length;
    try {
      node.setSelectionRange(end, end);
    } catch {
      // Some embedded webviews/jsdom builds lack setSelectionRange; focus is enough.
    }
  }, [composerTargetKey, composerMode]);

  // Inline delete confirmation focuses Cancel (not Delete) so Enter alone can
  // never remove a comment; the destructive button needs a deliberate move.
  useEffect(() => {
    if (confirmDeleteId === null) return;
    cancelDeleteRef.current?.focus({ preventScroll: true });
  }, [confirmDeleteId]);

  // Return keyboard focus to the line's gutter button (or a comment action)
  // after save/cancel/delete, once the re-render has put the target back.
  useEffect(() => {
    if (focusRequest === null) return;
    const node =
      focusRequest.kind === 'line'
        ? panelRef.current?.querySelector<HTMLButtonElement>(
            `[data-review-comment-button="${focusRequest.key}"]`,
          )
        : panelRef.current?.querySelector<HTMLButtonElement>(
            `[data-review-comment-id="${focusRequest.commentId}"] [data-review-comment-action="${focusRequest.action}"]`,
          );
    node?.focus({ preventScroll: true });
    setFocusRequest(null);
  }, [focusRequest]);

  const openComposerForLine = (anchor: ReviewAnchorLine) => {
    setShowComments(true);
    setConfirmDeleteId(null);
    if (composer !== null && composer.mode === 'new' && composer.targetKey === anchor.key) {
      textareaRef.current?.focus();
      return;
    }
    setComposer({
      mode: 'new',
      anchor,
      targetKey: anchor.key,
      commentId: null,
      detailLabel: reviewCommentLineLabel({
        path: normalizeCommentPath(anchor.path),
        line: anchor.line,
        side: anchor.side,
      }),
      body: '',
      error: '',
    });
  };

  const startEditComment = (comment: ReviewComment, anchor: ReviewAnchorLine | null) => {
    setShowComments(true);
    setConfirmDeleteId(null);
    const targetKey = anchor !== null ? anchor.key : `detached:${comment.id}`;
    if (composer !== null && composer.mode === 'edit' && composer.commentId === comment.id) {
      textareaRef.current?.focus();
      return;
    }
    setComposer({
      mode: 'edit',
      anchor,
      targetKey,
      commentId: comment.id,
      detailLabel: reviewCommentLineLabel(comment),
      body: comment.body,
      error: '',
    });
  };

  const cancelComposer = () => {
    const active = composer;
    if (active === null) return;
    setComposer(null);
    if (active.anchor !== null) {
      setFocusRequest({ kind: 'line', key: active.anchor.key });
    } else {
      diffRef.current?.focus({ preventScroll: true });
    }
  };

  const updateComposerBody = (body: string) => {
    setComposer((current) =>
      current === null || (current.body === body && current.error.length === 0)
        ? current
        : { ...current, body, error: '' },
    );
  };

  const saveComposer = () => {
    const active = composer;
    if (active === null) return;
    if (active.mode === 'edit') {
      const commentId = active.commentId;
      if (commentId === null) {
        setComposer({ ...active, error: REVIEW_COMMENT_ERRORS.missing });
        return;
      }
      const result = editReviewComment(
        allCommentsRef.current,
        commentId,
        active.body,
        Date.now(),
      );
      if (!result.ok) {
        setComposer({ ...active, error: result.message });
        textareaRef.current?.focus();
        return;
      }
      if (result.changed) commitComments(result.comments);
      setComposer(null);
      if (active.anchor !== null) setFocusRequest({ kind: 'line', key: active.anchor.key });
      return;
    }
    if (active.anchor === null) {
      setComposer(null);
      return;
    }
    const result = addReviewComment(
      allCommentsRef.current,
      {
        anchor: active.anchor,
        scope: { workspacePath: workspace, sessionId, source },
        body: active.body,
      },
      { id: nextReviewCommentId(), now: Date.now() },
    );
    if (!result.ok) {
      setComposer({ ...active, error: result.message });
      textareaRef.current?.focus();
      return;
    }
    commitComments(result.comments);
    setShowComments(true);
    setComposer(null);
    setFocusRequest({ kind: 'line', key: active.anchor.key });
  };

  const cancelDelete = () => {
    const id = confirmDeleteId;
    setConfirmDeleteId(null);
    if (id !== null) setFocusRequest({ kind: 'comment', commentId: id, action: 'delete' });
  };

  const confirmDeleteComment = (commentId: string) => {
    const before = allCommentsRef.current;
    const target = before.find((comment) => comment.id === commentId) ?? null;
    const next = removeReviewComment(before, commentId);
    if (next !== before) commitComments(next);
    setConfirmDeleteId(null);
    if (composer !== null && composer.commentId === commentId) setComposer(null);
    if (target !== null) {
      const resolved = resolvedComments.find((item) => item.comment.id === commentId);
      if (resolved?.anchor != null) {
        setFocusRequest({ kind: 'line', key: resolved.anchor.key });
      }
    }
  };

  const sendCommentToChat = (comment: ReviewComment) => {
    const draft = reviewCommentQuoteDraft(comment);
    if (draft !== null) onQuote(draft);
  };

  const toggleComments = () => {
    const next = !showComments;
    setShowComments(next);
    if (!next) {
      setComposer(null);
      setConfirmDeleteId(null);
    }
  };

  const onComposerKeyDown = (event: React.KeyboardEvent<HTMLTextAreaElement>) => {
    if (event.nativeEvent.isComposing) return;
    if (
      event.key === 'Escape' &&
      !event.metaKey &&
      !event.ctrlKey &&
      !event.altKey &&
      !event.shiftKey
    ) {
      event.preventDefault();
      event.stopPropagation();
      cancelComposer();
      return;
    }
    if (
      event.key === 'Enter' &&
      (event.metaKey || event.ctrlKey) &&
      !event.altKey &&
      !event.shiftKey
    ) {
      event.preventDefault();
      event.stopPropagation();
      saveComposer();
    }
  };

  const onConfirmKeyDown = (event: React.KeyboardEvent<HTMLDivElement>) => {
    if (
      event.key === 'Escape' &&
      !event.metaKey &&
      !event.ctrlKey &&
      !event.altKey &&
      !event.shiftKey
    ) {
      event.preventDefault();
      event.stopPropagation();
      cancelDelete();
    }
  };

  // Keep the active row visible while arrowing through a long list. Only the
  // group list scrolls: `scrollIntoView` would also scroll the drawer's
  // ancestors (including the sliding panel) while its entrance transform is
  // still running, nudging the whole workbench sideways at narrow widths.
  useEffect(() => {
    if (!open || activeIndex < 0) return;
    const list = listRef.current;
    const node = list?.querySelector<HTMLElement>(`[data-review-index="${activeIndex}"]`);
    if (!list || !node) return;
    const listRect = list.getBoundingClientRect();
    const rowRect = node.getBoundingClientRect();
    if (rowRect.top < listRect.top) {
      list.scrollTop -= listRect.top - rowRect.top;
    } else if (rowRect.bottom > listRect.bottom) {
      list.scrollTop += rowRect.bottom - listRect.bottom;
    }
  }, [open, activeIndex, files]);

  const refresh = useCallback(() => {
    setReloadKey((value) => value + 1);
  }, []);

  // --- T92: collapse handlers ----------------------------------------------
  const setFileCollapsed = (path: string, collapsed: boolean) => {
    setCollapsedPaths((previous) => {
      if (collapsed === previous.has(path)) return previous;
      const next = new Set(previous);
      if (collapsed) next.add(path);
      else next.delete(path);
      return next;
    });
    if (collapsed) {
      // Collapsing unmounts the diff rows: drop any diff selection so the
      // Quote action can't keep a stale draft for hidden code.
      clearTranscriptSelection();
      setSelectionQuote(null);
    }
  };

  const toggleSelectedCollapsed = () => {
    if (selected === null || !selectedCollapsible) return;
    setFileCollapsed(selected.path, !selectedCollapsed);
  };

  const toggleAllCollapsed = () => {
    if (collapsibleFiles.length === 0) return;
    if (allCollapsed) {
      setCollapsedPaths(new Set<string>());
      return;
    }
    setCollapsedPaths(new Set(collapsibleFiles.map((file) => file.path)));
    clearTranscriptSelection();
    setSelectionQuote(null);
  };

  // --- T92: copy / export patch --------------------------------------------
  const copyPatchText = async (build: ReturnType<typeof buildReviewPatch>) => {
    if (build.text.length === 0) {
      emitToast('info', 'No patch content to copy.');
      return;
    }
    const copied = await copyToClipboard(build.text);
    if (!copied) {
      emitToast('error', 'Couldn’t copy the patch.');
      return;
    }
    emitToast('success', reviewPatchCopiedToast(build));
  };

  const handleCopyPatch = () => {
    void copyPatchText(patchBuild);
  };

  const handleCopyFilePatch = () => {
    if (filePatchBuild === null) return;
    void copyPatchText(filePatchBuild);
  };

  /**
   * Export the whole review (`target: 'all'`) or the selected file
   * (`target: 'file'`). The native save dialog picks the `.patch` destination;
   * the host re-reads the review source, assembles the patch and writes it
   * atomically. Cancelling the dialog is silent; failures toast cleanly.
   */
  const handleExportPatch = async (target: 'all' | 'file') => {
    if (patchBusyRef.current) return;
    if (review === null) return;
    if (target === 'all' && files.length === 0) return;
    if (target === 'file' && selected === null) return;
    const build = target === 'all' ? patchBuild : filePatchBuild;
    if (build === null || build.text.length === 0) {
      emitToast('info', 'There’s no patch content to export.');
      return;
    }
    const filePath = target === 'file' && selected !== null ? selected.path : null;
    patchBusyRef.current = true;
    setPatchBusy(true);
    try {
      const chosen = await pickReviewPatchPath(
        defaultReviewPatchPath(workspacePath ?? '', source, filePath),
      );
      if (chosen === null) return;
      const saved = await exportReviewPatch(chosen, {
        source,
        base: source === 'branch' ? base : null,
        sessionId,
        file: filePath,
      });
      emitToast('success', reviewPatchSavedToast(saved.path, saved));
    } catch (reason: unknown) {
      emitToast('error', `Could not export the patch: ${describeReviewError(reason)}`);
    } finally {
      patchBusyRef.current = false;
      setPatchBusy(false);
    }
  };

  const onPanelKeyDown = (event: React.KeyboardEvent<HTMLElement>) => {
    const target = event.target instanceof HTMLElement ? event.target : null;
    if (
      target &&
      (target.tagName === 'INPUT' ||
        target.tagName === 'TEXTAREA' ||
        target.tagName === 'SELECT' ||
        target.isContentEditable)
    ) {
      return;
    }
    if (event.key === 'Escape' && !event.metaKey && !event.ctrlKey && !event.altKey && !event.shiftKey) {
      event.preventDefault();
      event.stopPropagation();
      // T77: Esc backs out of the innermost comment UI first (composer, then
      // delete confirmation), so it can never close the panel and lose a draft.
      if (composer !== null) {
        cancelComposer();
        return;
      }
      if (confirmDeleteId !== null) {
        cancelDelete();
        return;
      }
      // T61: Esc leaves the full-width state first, then a second Esc closes.
      if (expanded) {
        changeExpanded(false);
        return;
      }
      onClose();
      return;
    }
    // T77: arrow/Home/End/Enter inside the comment thread/composer are ordinary
    // control navigation, never changed-file selection.
    if (target !== null && target.closest('[data-review-comment-ui]') !== null) return;
    if (event.metaKey || event.ctrlKey || event.altKey) return;
    if (files.length === 0) return;
    if (event.key === 'ArrowDown') {
      event.preventDefault();
      const next = nextReviewPath(files, selectedPath, 1);
      if (next !== null) setSelectedPath(next);
      return;
    }
    if (event.key === 'ArrowUp') {
      event.preventDefault();
      const next = nextReviewPath(files, selectedPath, -1);
      if (next !== null) setSelectedPath(next);
      return;
    }
    if (event.key === 'Home' || event.key === 'End') {
      event.preventDefault();
      const edge = edgeReviewPath(files, event.key === 'Home' ? 'first' : 'last');
      if (edge !== null) setSelectedPath(edge);
      return;
    }
    if (event.key === 'Enter') {
      // Native activation on a focused row / header button is left alone.
      if (target && target.closest('button, a')) return;
      if (selected !== null) {
        event.preventDefault();
        diffRef.current?.focus({ preventScroll: true });
      }
    }
  };

  const summaryVisible = phase === 'ready' && review !== null && review.files.length > 0;
  const loading = phase === 'loading';
  // T68 source metadata comes from the latest response; an old response (or a
  // pre-T68 mock without `is_git`) leaves every source selectable.
  const availability = reviewSourceAvailability(review);
  const baseOptions = reviewBaseOptions(review, base);
  const baseValue = selectedReviewBase(review, base);
  const emptyMessage = reviewEmptyMessage(source, review?.base ?? baseValue);
  const sourceDisabled = (option: ReviewSource): boolean => {
    if (option === 'uncommitted') return !availability.uncommitted;
    if (option === 'branch') return !availability.branch;
    return false;
  };
  const sourceTitle = (option: ReviewSource): string => {
    if (sourceDisabled(option)) {
      return option === 'branch' ? 'No base branch available.' : 'Not a git repository.';
    }
    return REVIEW_SOURCE_TITLES[option];
  };

  // --- T77 comment UI renderers --------------------------------------------
  const renderComposer = () => {
    const active = composer;
    if (active === null) return null;
    const length = reviewCommentBodyLength(active.body);
    const overLimit = length > MAX_REVIEW_COMMENT_BODY;
    const error = active.error.length > 0
      ? active.error
      : overLimit
        ? REVIEW_COMMENT_ERRORS.tooLong
        : '';
    const errorId = `review-comment-error-${active.targetKey.replace(/[^a-zA-Z0-9_-]/g, '-')}`;
    const inputLabel =
      active.mode === 'edit'
        ? `Edit comment on ${active.detailLabel}`
        : `Comment on ${active.detailLabel}`;
    return (
      <div
        className={`review-comment-composer${overLimit ? ' is-over-limit' : ''}`}
        data-review-composer={active.targetKey}
        data-review-composer-mode={active.mode}
        data-review-comment-ui
        role="group"
        aria-label={inputLabel}
      >
        <div className="review-comment-composer-head">
          <span className="review-comment-composer-title">
            {active.mode === 'edit' ? 'Edit comment' : 'Add comment'}
          </span>
          <span className="review-comment-composer-loc mono" title={active.detailLabel}>
            {active.detailLabel}
          </span>
        </div>
        <textarea
          ref={textareaRef}
          className="review-comment-input"
          data-review-comment-input
          value={active.body}
          aria-label={inputLabel}
          aria-invalid={error.length > 0}
          aria-describedby={error.length > 0 ? errorId : undefined}
          placeholder={
            active.mode === 'edit'
              ? 'Edit your comment…'
              : 'Write a comment about this line…'
          }
          rows={3}
          spellCheck
          onChange={(event) => updateComposerBody(event.target.value)}
          onKeyDown={onComposerKeyDown}
        />
        {error.length > 0 && (
          <div className="review-comment-error" id={errorId} role="alert" data-review-comment-error>
            <AlertTriangle size={11} aria-hidden="true" />
            <span>{error}</span>
          </div>
        )}
        <div className="review-comment-composer-foot">
          <div className="review-comment-composer-meta">
            <span
              className={`review-comment-length muted tabular${overLimit ? ' is-over' : ''}`}
              aria-hidden="true"
            >
              {length.toLocaleString('en-US')}/{MAX_REVIEW_COMMENT_BODY.toLocaleString('en-US')}
            </span>
            <span className="review-comment-hint muted" aria-hidden="true">
              ⌘/Ctrl+Enter to save · Esc to cancel
            </span>
          </div>
          <div className="review-comment-composer-actions">
            <button
              type="button"
              className="button button-quiet review-comment-cancel"
              data-review-comment-action="cancel-composer"
              onClick={cancelComposer}
            >
              Cancel
            </button>
            <button
              type="button"
              className="button button-primary review-comment-save"
              data-review-comment-action="save-comment"
              title="Save comment (⌘/Ctrl+Enter)"
              onClick={saveComposer}
            >
              Save
            </button>
          </div>
        </div>
      </div>
    );
  };

  const renderCommentCard = (resolved: ResolvedReviewComment) => {
    const comment = resolved.comment;
    const loc = reviewCommentLineLabel(comment);
    const editing =
      composer !== null && composer.mode === 'edit' && composer.commentId === comment.id;
    const editingDetached = editing && composer !== null && composer.anchor === null;
    const confirming = confirmDeleteId === comment.id;
    return (
      <article
        key={comment.id}
        className={`review-comment${resolved.status !== 'current' ? ' is-outdated' : ''}${
          editing ? ' is-editing' : ''
        }`}
        data-review-comment-id={comment.id}
        data-review-comment-status={resolved.status}
        data-review-comment-ui
        aria-label={`Comment by ${comment.author} on ${loc}`}
      >
        <div className="review-comment-head">
          <span className="review-comment-author">{comment.author}</span>
          <span
            className="review-comment-time muted"
            title={formatReviewCommentTimestamp(comment.createdAt)}
          >
            {formatReviewCommentTime(comment.createdAt)}
          </span>
          {comment.updatedAt > comment.createdAt && (
            <span
              className="review-comment-edited muted"
              title={`Edited ${formatReviewCommentTimestamp(comment.updatedAt)}`}
            >
              edited
            </span>
          )}
          {resolved.status !== 'current' && (
            <span
              className="review-comment-outdated"
              data-review-comment-outdated={resolved.status}
              title="The diff line this comment was anchored to no longer matches exactly."
            >
              <AlertTriangle size={11} aria-hidden="true" />
              <span>{reviewCommentStatusLabel(resolved)}</span>
            </span>
          )}
          <span className="review-comment-loc mono muted" title={loc}>
            {loc}
          </span>
        </div>
        {!editing && <div className="review-comment-body">{comment.body}</div>}
        {!confirming && (
          <div className="review-comment-actions">
            <button
              type="button"
              className="review-comment-action review-comment-action-quote"
              data-review-comment-action="quote"
              aria-label={`Send comment on ${loc} to chat`}
              title="Add this comment to the chat composer as a quote"
              onClick={() => sendCommentToChat(comment)}
            >
              <QuoteIcon size={11} strokeWidth={1.9} aria-hidden="true" />
              Send to chat
            </button>
            <button
              type="button"
              className="review-comment-action"
              data-review-comment-action="edit"
              aria-label={`Edit comment on ${loc}`}
              onClick={() => startEditComment(comment, resolved.anchor)}
            >
              Edit
            </button>
            <button
              type="button"
              className="review-comment-action review-comment-action-danger"
              data-review-comment-action="delete"
              aria-label={`Delete comment on ${loc}`}
              onClick={() => setConfirmDeleteId(comment.id)}
            >
              Delete
            </button>
          </div>
        )}
        {confirming && (
          <div
            className="review-comment-confirm"
            data-review-comment-confirm
            data-review-comment-ui
            role="group"
            aria-label="Confirm delete comment"
            onKeyDown={onConfirmKeyDown}
          >
            <span className="review-comment-confirm-text">Delete this comment?</span>
            <button
              type="button"
              className="button button-danger review-comment-confirm-delete"
              data-review-comment-action="confirm-delete"
              aria-label={`Delete comment on ${loc} permanently`}
              onClick={() => confirmDeleteComment(comment.id)}
            >
              Delete comment
            </button>
            <button
              type="button"
              ref={cancelDeleteRef}
              className="button button-quiet review-comment-confirm-cancel"
              data-review-comment-action="cancel-delete"
              onClick={cancelDelete}
            >
              Cancel
            </button>
          </div>
        )}
        {editingDetached && renderComposer()}
      </article>
    );
  };

  const renderCommentSlot = (
    anchor: ReviewAnchorLine,
    lineComments: readonly ResolvedReviewComment[],
  ) => (
    <>
      {lineComments.map((resolved) => renderCommentCard(resolved))}
      {composer !== null && composer.anchor !== null && composer.anchor.key === anchor.key
        ? renderComposer()
        : null}
    </>
  );

  return (
    <section
      ref={panelRef}
      className={`dock-panel review-panel${expanded ? ' is-expanded' : ''}`}
      id="dock-panel-review"
      role="tabpanel"
      aria-labelledby="dock-tab-review"
      hidden={!open}
      inert={!open}
      tabIndex={-1}
      data-dock-panel="review"
      data-review-expanded={expanded ? 'true' : 'false'}
      data-review-comments-shown={showComments ? 'true' : 'false'}
      onKeyDown={onPanelKeyDown}
    >
        <div
          className="review-toolbar review-sources"
          data-review-sources
          data-review-source-current={source}
        >
          <div className="review-source-tabs" role="group" aria-label="Review source">
            {REVIEW_SOURCES.map((option) => {
              const disabled = sourceDisabled(option);
              const active = source === option;
              return (
                <button
                  key={option}
                  type="button"
                  className={`review-source-tab${active ? ' is-active' : ''}`}
                  aria-pressed={active}
                  disabled={disabled}
                  title={sourceTitle(option)}
                  data-review-source={option}
                  onClick={() => {
                    if (disabled || active) return;
                    setSource(option);
                  }}
                >
                  {REVIEW_SOURCE_LABELS[option]}
                </button>
              );
            })}
          </div>
          {source === 'branch' && baseOptions.length > 0 && (
            <label
              className="review-base-picker"
              title={
                review?.current_branch
                  ? `Compare ${review.current_branch} against ${baseValue}`
                  : 'Compare against a base ref'
              }
            >
              <GitBranch size={12} aria-hidden="true" />
              <span className="review-base-prefix" aria-hidden="true">
                vs
              </span>
              <select
                className="review-base-select"
                aria-label="Base branch"
                data-testid="review-base-select"
                value={baseValue}
                onChange={(event) => {
                  const next = event.target.value;
                  setBase(next.length > 0 ? next : null);
                }}
              >
                {baseOptions.map((option) => (
                  <option key={option} value={option}>
                    {option}
                  </option>
                ))}
              </select>
            </label>
          )}
          {availability.note !== null && (
            <span className="review-sources-note muted" data-review-source-note>
              {availability.note}
            </span>
          )}
          <div className="review-toolbar-end">
            {summaryVisible && review !== null && (
              <span className="review-summary muted tabular" data-review-summary>
                {reviewSummary(review.totals)}
              </span>
            )}
            <div className="review-toolbar-actions" role="group" aria-label="Review actions">
              <button
                type="button"
                className={`icon-button review-action review-comments-toggle${
                  showComments ? ' is-active' : ''
                }`}
                aria-label={showComments ? 'Hide comments' : 'Show comments'}
                aria-pressed={showComments}
                title={`${showComments ? 'Hide' : 'Show'} inline comments · ${reviewCommentCountLabel(
                  workspaceCommentCount,
                )} saved for this workspace`}
                data-testid="review-comments-toggle"
                data-review-comment-total={workspaceCommentCount}
                onClick={toggleComments}
              >
                <MessageSquare size={14} strokeWidth={1.9} aria-hidden="true" />
                {workspaceCommentCount > 0 && (
                  <span className="review-comments-count tabular" aria-hidden="true">
                    {workspaceCommentCount}
                  </span>
                )}
              </button>
              <button
                type="button"
                className="icon-button review-action review-quote-action"
                aria-label={QUOTE_COPY.quoteSelection}
                title="Quote selection into chat"
                data-testid="review-quote-action"
                disabled={selectionQuote === null}
                onMouseDown={(event) => {
                  // Keep the diff selection alive through the click; the draft is
                  // captured from state or the live selection in the handler.
                  event.preventDefault();
                }}
                onClick={quoteSelectedDiff}
              >
                <QuoteIcon size={14} strokeWidth={1.9} aria-hidden="true" />
              </button>
              <button
                type="button"
                className="icon-button review-action"
                aria-label="Refresh changes"
                title="Refresh changes"
                onClick={refresh}
                disabled={loading}
              >
                <RefreshCw
                  size={14}
                  className={loading ? 'spin' : undefined}
                  aria-hidden="true"
                />
              </button>
              <button
                type="button"
                className="icon-button review-action review-copy-patch-action"
                aria-label="Copy patch"
                title={
                  patchAvailable
                    ? 'Copy the unified patch for all changed files'
                    : 'No patch content to copy'
                }
                data-testid="review-copy-patch"
                disabled={!patchAvailable}
                onClick={handleCopyPatch}
              >
                <ClipboardCopy size={14} strokeWidth={1.9} aria-hidden="true" />
              </button>
              <button
                type="button"
                className="icon-button review-action review-export-patch-action"
                aria-label="Export patch"
                title={
                  patchAvailable
                    ? 'Save the unified patch for all changed files…'
                    : 'No patch content to export'
                }
                data-testid="review-export-patch"
                aria-busy={patchBusy}
                disabled={!patchAvailable || patchBusy}
                onClick={() => {
                  void handleExportPatch('all');
                }}
              >
                <Download
                  size={14}
                  strokeWidth={1.9}
                  className={patchBusy ? 'spin' : undefined}
                  aria-hidden="true"
                />
              </button>
              <button
                type="button"
                className="icon-button review-action review-expand-action"
                aria-label={expanded ? 'Restore review' : 'Expand review'}
                aria-pressed={expanded}
                title={
                  expanded
                    ? 'Restore the dock'
                    : 'Expand Review to the full workspace width'
                }
                data-testid="review-expand-action"
                onClick={() => changeExpanded(!expanded)}
              >
                {expanded ? (
                  <Minimize2 size={14} aria-hidden="true" />
                ) : (
                  <Maximize2 size={14} aria-hidden="true" />
                )}
              </button>
            </div>
          </div>
        </div>

        {storageWarning && (
          <div className="review-storage-warning" role="alert" data-review-storage-warning>
            <AlertTriangle size={12} aria-hidden="true" />
            <span>{REVIEW_COMMENT_ERRORS.storage}</span>
          </div>
        )}

        {loading ? (
          <div className="review-state" role="status">
            <Spinner size={16} />
            <span>Loading changes…</span>
          </div>
        ) : phase === 'error' ? (
          <div className="review-state review-state-error" role="alert">
            <AlertTriangle size={16} aria-hidden="true" />
            <div className="review-error-copy">
              <div className="review-state-title">Couldn’t load changes.</div>
              <div className="review-state-detail muted">{error}</div>
            </div>
            <button type="button" className="button" onClick={refresh}>
              Retry
            </button>
          </div>
        ) : files.length === 0 ? (
          <div className="review-empty" role="status" data-review-empty={source}>
            <FileDiff size={22} aria-hidden="true" />
            <div className="review-empty-title">{emptyMessage}</div>
            {workspaceCommentCount > 0 && (
              <div className="review-empty-comments muted" data-review-comments-kept>
                <MessageSquare size={12} aria-hidden="true" />
                <span>
                  {reviewCommentCountLabel(workspaceCommentCount)} saved locally for this
                  workspace — they reappear when the file is in view.
                </span>
              </div>
            )}
          </div>
        ) : (
          <div className="review-body">
            {review?.totals.truncated && (
              <div className="review-truncated" role="status">
                <AlertTriangle size={13} aria-hidden="true" />
                <span>Some changes aren’t shown.</span>
              </div>
            )}
            <div
              ref={listRef}
              className="review-groups"
              role="listbox"
              tabIndex={0}
              aria-label="Changed files"
              aria-activedescendant={activeIndex >= 0 ? `review-file-${activeIndex}` : undefined}
            >
              {groups.map((group) => {
                const GroupIcon = GROUP_ICONS[group.status];
                return (
                  <div
                    className="review-group"
                    key={group.status}
                    role="group"
                    aria-label={`${group.label} (${group.files.length})`}
                  >
                    <div className="review-group-head">
                      <GroupIcon size={12} aria-hidden="true" />
                      <span className="review-group-title">{group.label}</span>
                      <span className="review-group-count tabular">{group.files.length}</span>
                    </div>
                    {group.files.map((file) => {
                      const index = flat.findIndex((entry) => entry.path === file.path);
                      const active = file.path === selectedPath;
                      return (
                        <button
                          key={file.path}
                          id={`review-file-${index}`}
                          type="button"
                          role="option"
                          aria-selected={active}
                          data-review-index={index}
                          data-review-path={file.path}
                          className={`review-row${active ? ' is-active' : ''}`}
                          tabIndex={-1}
                          title={file.old_path ? `${file.old_path} → ${file.path}` : file.path}
                          onClick={() => setSelectedPath(file.path)}
                        >
                          <span
                            className={`review-mark review-mark-${file.status}`}
                            aria-hidden="true"
                          >
                            {STATUS_MARK[file.status]}
                          </span>
                          <span className="review-row-path mono">{file.path}</span>
                          {(fileCommentCounts.get(file.path) ?? 0) > 0 && (
                            <span
                              className="review-row-comment-count tabular"
                              title={`${reviewCommentCountLabel(
                                fileCommentCounts.get(file.path) ?? 0,
                              )} on this file`}
                              data-review-file-comment-count={fileCommentCounts.get(file.path)}
                            >
                              <MessageSquare size={10} aria-hidden="true" />
                              <span aria-hidden="true">
                                {fileCommentCounts.get(file.path)}
                              </span>
                            </span>
                          )}
                          <span className="review-row-stats tabular">
                            <span className="diff-stat-add">+{file.additions}</span>
                            <span className="diff-stat-del">−{file.deletions}</span>
                          </span>
                        </button>
                      );
                    })}
                  </div>
                );
              })}
            </div>

            <div
              ref={diffRef}
              className="review-diff-pane"
              data-review-diff
              data-review-path={selected?.path ?? undefined}
              tabIndex={0}
              aria-label={selected ? `Diff for ${selected.path}` : 'Diff'}
            >
              {selected !== null ? (
                <>
                  <div
                    className="review-diff-head"
                    data-review-collapsed={selectedCollapsed ? 'true' : 'false'}
                    data-review-file-status={selected.status}
                  >
                    <span className="review-diff-title">
                      <span
                        className={`review-mark review-mark-${selected.status}`}
                        role="img"
                        aria-label={reviewStatusLabel(selected.status)}
                        title={reviewStatusLabel(selected.status)}
                      >
                        {STATUS_MARK[selected.status]}
                      </span>
                      <span
                        className="mono review-diff-path"
                        title={
                          selected.old_path
                            ? `${selected.old_path} → ${selected.path}`
                            : selected.path
                        }
                      >
                        {selected.old_path
                          ? `${selected.old_path} → ${selected.path}`
                          : selected.path}
                      </span>
                    </span>
                    <span className="review-diff-meta">
                      <span className="review-diff-stats tabular">
                        <span className="diff-stat-add">+{selected.additions}</span>
                        <span className="diff-stat-del">−{selected.deletions}</span>
                      </span>
                      {(resolvedComments.length > 0 || selectedCollapsed) && (
                        <span
                          className={`review-diff-comment-total muted tabular${
                            resolvedComments.length === 0 ? ' is-empty' : ''
                          }`}
                          data-review-diff-comment-total={resolvedComments.length}
                          title={`${reviewCommentCountLabel(resolvedComments.length)} on this file`}
                        >
                          <MessageSquare size={11} aria-hidden="true" />
                          <span>{resolvedComments.length}</span>
                        </span>
                      )}
                      <span
                        className="review-diff-actions"
                        role="group"
                        aria-label="File diff actions"
                      >
                        {selectedCollapsible && (
                          <button
                            type="button"
                            className="icon-button review-diff-action review-collapse-file"
                            aria-label={selectedCollapsed ? 'Expand file' : 'Collapse file'}
                            aria-expanded={!selectedCollapsed}
                            aria-controls="review-diff-body"
                            title={
                              selectedCollapsed
                                ? 'Expand this file’s diff'
                                : 'Collapse this file’s diff'
                            }
                            data-testid="review-collapse-file"
                            onClick={toggleSelectedCollapsed}
                          >
                            {selectedCollapsed ? (
                              <ChevronRight size={14} strokeWidth={2} aria-hidden="true" />
                            ) : (
                              <ChevronDown size={14} strokeWidth={2} aria-hidden="true" />
                            )}
                          </button>
                        )}
                        <button
                          type="button"
                          className="icon-button review-diff-action review-copy-file-patch"
                          aria-label="Copy file patch"
                          title={
                            filePatchAvailable
                              ? 'Copy the unified patch for this file'
                              : 'No patch content for this file'
                          }
                          data-testid="review-copy-file-patch"
                          disabled={!filePatchAvailable}
                          onClick={handleCopyFilePatch}
                        >
                          <Copy size={13} strokeWidth={1.9} aria-hidden="true" />
                        </button>
                        <button
                          type="button"
                          className="icon-button review-diff-action review-export-file-patch"
                          aria-label="Export file patch"
                          title={
                            filePatchAvailable
                              ? 'Save the unified patch for this file…'
                              : 'No patch content for this file'
                          }
                          data-testid="review-export-file-patch"
                          aria-busy={patchBusy}
                          disabled={!filePatchAvailable || patchBusy}
                          onClick={() => {
                            void handleExportPatch('file');
                          }}
                        >
                          <Download
                            size={13}
                            strokeWidth={1.9}
                            className={patchBusy ? 'spin' : undefined}
                            aria-hidden="true"
                          />
                        </button>
                        {collapsibleFiles.length > 1 && (
                          <button
                            type="button"
                            className="icon-button review-diff-action review-collapse-all"
                            aria-label={allCollapsed ? 'Expand all files' : 'Collapse all files'}
                            title={
                              allCollapsed
                                ? 'Expand every file diff'
                                : 'Collapse every file diff'
                            }
                            data-testid="review-collapse-all"
                            onClick={toggleAllCollapsed}
                          >
                            {allCollapsed ? (
                              <ChevronsUpDown size={14} strokeWidth={1.9} aria-hidden="true" />
                            ) : (
                              <ChevronsDownUp size={14} strokeWidth={1.9} aria-hidden="true" />
                            )}
                          </button>
                        )}
                      </span>
                    </span>
                  </div>
                  {selectedCollapsed ? (
                    <div className="review-collapsed" id="review-diff-body" role="status">
                      <FileDiff size={14} aria-hidden="true" />
                      <span>
                        Diff collapsed · +{selected.additions} −{selected.deletions} ·{' '}
                        {reviewCommentCountLabel(resolvedComments.length)} on this file
                      </span>
                    </div>
                  ) : selected.binary ? (
                    <div className="review-binary muted">Binary file — diff not shown</div>
                  ) : selected.diff.length === 0 ? (
                    <div className="review-binary muted">
                      {selected.truncated
                        ? 'Diff omitted — change limit reached.'
                        : 'No textual changes.'}
                    </div>
                  ) : (
                    <>
                      {selected.truncated && (
                        <NoticeBanner
                          kind="warning"
                          text="Diff truncated."
                          className="review-diff-truncated"
                        />
                      )}
                      <div className="review-diff" id="review-diff-body">
                        <ReviewDiff
                          path={selected.path}
                          oldPath={selected.old_path ?? null}
                          diff={selected.diff}
                          comments={resolvedComments}
                          showComments={showComments}
                          activeAnchorKey={composer?.anchor?.key ?? null}
                          onCommentClick={openComposerForLine}
                          renderCommentSlot={renderCommentSlot}
                        />
                      </div>
                    </>
                  )}
                  {showComments && detachedComments.length > 0 && (
                    <section
                      className="review-comments-detached"
                      data-review-comments-detached
                      data-review-comment-ui
                      aria-label="Comments not shown in this diff"
                    >
                      <div className="review-comments-detached-head">
                        <AlertTriangle size={12} aria-hidden="true" />
                        <span>
                          {detachedComments.length === 1
                            ? '1 comment isn’t on a line in this diff'
                            : `${detachedComments.length} comments aren’t on a line in this diff`}
                        </span>
                        <span className="muted">
                          Kept locally — they reappear when the line does.
                        </span>
                      </div>
                      {detachedComments.map((resolved) => renderCommentCard(resolved))}
                    </section>
                  )}
                </>
              ) : (
                <div className="review-no-file muted">Select a file</div>
              )}
            </div>
          </div>
        )}
    </section>
  );
}
