// T30 — Review tab of the unified Workspace dock.
//
// A read-only right-hand workbench tool: the active session's
// changed files (earliest snapshot baseline → current workspace, scoped to the
// union of that session's recorded snapshot paths) grouped as Modified / Added
// / Deleted, with the selected file's bounded unified diff below. Every
// rendering rule (grouping, summary, selection, shortcut) lives in
// `lib/review.ts`; fetching is one read-only `review_changes` invoke.
//
// T68: the source selector switches between `Session` (default snapshot
// review), `Uncommitted` (Git working tree vs HEAD), `Branch` (working tree
// vs the merge base) and `Committed` (HEAD vs the same merge base). Source
// and base are remembered only while the drawer stays open and reset on close,
// reopen or a session switch. Non-Git workspaces disable the Git sources with a
// short note. A Git repo with no base disables both comparisons.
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
// T97: comments are now real one-level threads with resolve/reopen. A root
// comment can be replied to (replies render indented under the root and attach
// to the root even when you reply to a reply); replies inherit the root anchor,
// edit/delete like roots, and `Send to chat` quotes them as
// `Review comment · path:line (reply)` with a capped `Reply to` excerpt. The
// root can be resolved (check icon) → the thread collapses to a compact
// `Resolved · You · snippet · N replies` bar with `Show thread` / `Reopen`.
// A "Show resolved" toggle (`aria-pressed`, default on, in-memory only) hides
// resolved bars and their gutter markers. Deleting a root with replies asks
// `Delete this thread and its N replies?` and cascades; deleting a reply
// removes only that reply. Counts: the gutter shows all visible comments in
// the line's threads (muted check when all resolved), the toolbar badge shows
// the workspace total comments, and the summary bar adds `Open (N)` /
// `Resolved (N)` thread counts. Storage is schema v2 (`…v2` key) and migrates
// T77's `…v1` record on load/next save.
//
// T92: the Review diff gets lazy Shiki syntax highlighting (ReviewDiff +
// `lib/reviewHighlight.ts`), per-file collapse/expand (state lives here per
// file path; reset on close/reopen/source/session switches, not persisted),
// and Copy patch / Copy file patch / Export patch (save dialog → host
// `export_review_patch` re-reads the review and writes a real unified patch
// atomically; `lib/reviewPatch.ts` mirrors the assembly for clipboard copies).
//
// T102: intra-line word-level highlighting on paired add/remove lines
// (`lib/reviewWordDiff.ts`, rendered by `ReviewDiff`) with an in-memory
// `Inline changes` toggle, plus an `Ignore whitespace` toggle for the Git
// sources (real `git diff --ignore-all-space` on the host; counts/status/patch
// reflect the filtered view and the exported patch re-reads with the same
// flag). The Session snapshot source cannot filter whitespace, so its toggle
// is disabled with an honest hint and the host rejects `ignoreWhitespace` for
// Session. Toggling reloads, drops collapse/composer state, keeps comments
// (anchors recompute → changed/detached per T77/T97) and preserves the
// selected path when it is still present in the filtered review.
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import {
  AlertTriangle,
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  ChevronsDownUp,
  ChevronsUpDown,
  ClipboardCopy,
  Columns2,
  Check,
  CheckCheck,
  Copy,
  Download,
  FileDiff,
  FileMinus,
  FilePen,
  FilePlus,
  FileText,
  FolderTree,
  GitBranch,
  Maximize2,
  MessageSquare,
  MessageSquarePlus,
  Minimize2,
  Quote as QuoteIcon,
  RefreshCw,
  Reply as ReplyIcon,
  RotateCcw,
  Search,
  SpellCheck,
  UnfoldVertical,
  X,
} from 'lucide-react';
import { isTauri } from '../lib/tauri';
import {
  exportReviewPatch,
  exportReviewedPatch,
  pickReviewPatchPath,
  prepareReviewExport,
  reviewChanges,
  reviewPage,
  validNativeTicket,
  type ReviewFile,
  type ReviewFileStatus,
  type ReviewSource,
  type SessionReview,
} from '../contract';
import {
  committedReview,
  describeReviewError,
  flattenReviewFiles,
  groupReviewFiles,
  REVIEW_IGNORE_WHITESPACE_LABEL,
  REVIEW_SOURCE_LABELS,
  REVIEW_SOURCE_TITLES,
  REVIEW_SOURCES,
  REVIEW_WHITESPACE_SESSION_HINT,
  reviewBaseOptions,
  reviewEmptyMessage,
  reviewIgnoreWhitespaceActive,
  reviewRef,
  reviewSourceAvailability,
  reviewStatusLabel,
  reviewSupportsIgnoreWhitespace,
  reviewSummary,
  reviewUsesBase,
  selectedReviewBase,
} from '../lib/review';
import {
  buildReviewPatch,
  defaultReviewPatchPath,
  reviewPatchCopiedToast,
  reviewPatchSavedToast,
} from '../lib/reviewPatch';
import { useButtonCopy } from '../lib/copyAction';
import { emitToast } from '../lib/toastBus';
import { QUOTE_COPY, type QuoteDraft } from '../lib/messageQuotes';
import {
  canCommentOnSelection,
  clearTranscriptSelection,
  commentOnSelection,
  resolveReviewQuoteSelection,
  sameReviewActions,
  sameReviewSelection,
  type ReviewSelectionQuote,
} from '../lib/messageQuotesDom';
import {
  addReviewComment,
  buildReviewAnchors,
  buildReviewThreads,
  commentComparison,
  commentsForWorkspace,
  countCommentsForPath,
  detachedReviewThreads,
  editReviewComment,
  formatReviewCommentTime,
  formatReviewCommentTimestamp,
  isReviewReply,
  MAX_REVIEW_COMMENT_BODY,
  MAX_REVIEW_COMMENT_LINE_TEXT,
  nextReviewCommentId,
  removeReviewComment,
  replyToComment,
  reviewCommentCounts,
  resolveReviewComments,
  sameReviewComparison,
  REVIEW_COMMENT_ERRORS,
  reviewCommentBodyLength,
  reviewCommentCountLabel,
  reviewCommentLineLabel,
  reviewCommentQuoteDraft,
  reviewCommentStatusLabel,
  reviewReplyCountLabel,
  reviewThreadCountLabel,
  reviewThreadRootId,
  reviewThreadSnippet,
  setCommentResolved,
  type ResolvedReviewComment,
  type ReviewAnchorLine,
  type ReviewComment,
  type ReviewThread,
} from '../lib/reviewComments';
import { useReviewDraftUndo, type ReviewComposerState } from '../lib/reviewDraftUndo';
import { indexReviewRanges } from '../lib/reviewRanges';
import { ReviewDraftTray } from './ReviewDraftTray';
import { ReviewFolders, revealReviewTarget, type FolderFile } from './ReviewFolders';
import { ReviewUntrackedFolder, UntrackedChooser } from './ReviewUntrackedFolder';
import { untrackedChoices } from '../lib/reviewUntracked';
import { folderOrder } from '../lib/reviewFolders';
import { findScale } from '../lib/findDom';
import { forgetDraft, MAX_REVIEW_DRAFTS, useReviewDraftMemory, type ReviewDraftMemory } from '../lib/reviewDrafts';
import { registerCommentPane } from '../lib/reviewSelectionComment';
import { savedReviewTarget, useReviewCommentStorage } from '../lib/reviewCommentStorage';
import {
  bindReviewQuote, locateReviewQuote, reviewTargetFile, type ReviewCommentRequest, type ReviewCommentTarget,
  type ReviewQuoteOrigin,
} from '../lib/reviewCommentReveal';
import { watchReviewFiles, type ReviewFileWatch, type ReviewObservation } from '../lib/reviewCommentQuotes';
import { validTabPath } from '../lib/fileTabs';
import { savedReviewBackup, unreadableReviewBackup } from '../lib/reviewRecovery';
import { resolveToolChange, type ToolChangeRequest } from '../lib/toolChange';
import { exactFileReview, matchesFilesRequest, unavailableFileReview, type FilesReviewRequest } from '../lib/reviewFile';
import {
  recallReviewFile, rememberReviewFile, retireReviewChoices, validReviewOwner, type ReviewFileMemory,
} from '../lib/reviewFileMemory';
import { ReviewDiff } from './ReviewDiff';
import { ReviewOverview } from './ReviewOverview';
import { MIN_REVIEW_OVERVIEW_ROWS } from '../lib/reviewOverview';
import { useReviewContext } from '../lib/reviewContext';
import { reviewImageMime, reviewImageTarget } from '../lib/reviewImage';
import { ReviewImage } from './ReviewImage';
import { ReviewTurn } from './ReviewTurn';
import { ReviewWrap } from './ReviewWrap';
import { reviewTurn } from '../lib/reviewTurn';
import type { TurnView } from '../lib/ledger';
import { MAX_REVIEW_PATH_QUERY, reviewPaths } from '../lib/reviewPaths';
import { ReviewFindBar, ReviewFindButton, useReviewFind } from './ReviewFindBar';
import { enterReviewLines, reviewFileKeys, reviewTextSelection, stepReviewFile, stepReviewHunk } from '../lib/reviewKeys';
import { useReviewSelection } from '../lib/reviewSelection';
import { useReviewActivation } from '../lib/reviewActivation';
import type { HunkChoice, HunkStep } from '../lib/reviewHunks';
import { ReviewHunks } from './ReviewHunks';
import { resolveKeymapAction, reviewExpansionShortcut, type EffectiveKeymap } from '../lib/keymap';
import { shortcutTitle } from '../lib/view';
import { hasCodeSelection, positionReviewHit, reviewSelectionAnchor, useReviewLayout } from '../lib/reviewLayoutView';
import { firstFileIndices, type PrepareFileMention } from '../lib/fileMention';
import { useFileMention } from './FileMention';
import { getContextMenuRequest, showContextMenu } from './ContextMenu';
import { fileTargetLabel, reviewFileTarget, reviewFindTargets, type FileNavigation } from '../lib/fileNavigation';
import { NoticeBanner } from './Notice';
import { Spinner } from './ui';
import { CommentField } from './CommentField';
import type { CommentProject } from '../lib/commentFiles';

export interface ReviewPanelProps {
  commentProject?: CommentProject;
  /** Only supplied by the visible root chat with file edits enabled. */
  lastTurns?: readonly TurnView[];
  /** Main-window liveness only. Media requires a separate native receipt. */
  imageCurrent?: () => boolean;
  /** Whether the Review tab is showing (kept mounted; hidden while inactive). */
  open: boolean;
  /** Active workspace session; `null` on a fresh draft thread. */
  sessionId: string | null;
  sessionCreatedAt?: number | null;
  fileMemory?: ReviewFileMemory;
  draftMemory?: ReviewDraftMemory;
  revealComment?: ReviewCommentRequest | null;
  /**
   * T77: workspace whose comments are shown. Comments are local-only and
   * scoped per workspace path; switching workspaces filters the store.
   */
  workspacePath?: string;
  navigation?: FileNavigation;
  prepareMention?: PrepareFileMention;
  keymap?: EffectiveKeymap;
  /** Preserve unmodified reading/navigation keys in screen reader mode. */
  readingKeys?: boolean;
  change?: ToolChangeRequest & { anchor: HTMLElement };
  /** A live timeline opener may only navigate the patch actually on screen. */
  toolJump?: {
    authority: object;
    current: (request: ToolChangeRequest) => boolean;
    showing: { current: (() => ToolChangeRequest | null) | null };
  };
  fileRequest?: FilesReviewRequest;
  onShowAll?: () => void;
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
  onCommentsChange?: (rows: ReviewComment[]) => void;
  onReviewRead?: (change: ReviewObservation) => void;
  reviewWatch?: { current: ReviewFileWatch | null };
  reviewWatchUnavailable?: boolean;
}

type ReviewPhase = 'idle' | 'loading' | 'ready' | 'error';

function currentReviewThread(
  target: ReviewCommentTarget, sessionId: string | null, anchors: ReviewAnchorLine[],
) {
  const notes = target.root ? [target.root, target.comment] : [target.comment];
  const resolved = resolveReviewComments(notes, target.path, anchors, {
    source: target.source, sessionId, truncated: false,
    ...commentComparison(target.source, target.comparison, target.branch, target.whitespace),
  });
  const row = resolved.find(item => item.comment.id === target.comment.id);
  return !!row?.anchor && row.status === 'current' && !row.anchor.snippetOnly &&
    row.anchor.oldPath === target.oldPath && row.rootId === (target.root ?? target.comment).id;
}

/** Observe the reads already requested by the user. The app evaluates
 * matching quotes immediately, without caching a diff or its text. */
function followReviewRead(
  owner: ReviewQuoteOrigin['owner'], observe: ReviewPanelProps['onReviewRead'],
  view: Pick<ReviewCommentTarget, 'source' | 'base' | 'whitespace'>, file?: string,
) {
  const read = { owner, file };
  let pending = true;
  observe?.({ read, result: 'loading' });
  return (review?: SessionReview) => {
    if (!pending) return;
    pending = false;
    if (!review) return observe?.({ read, result: 'unavailable' });
    const byPath = new Map<string, ReviewAnchorLine[]>();
    observe?.({ read, result: target => {
      if (view.source !== target.source || view.base !== target.base || view.whitespace !== target.whitespace) return false;
      const entry = reviewTargetFile(target, review, owner.sessionId);
      if (!entry) return false;
      let anchors = byPath.get(entry.path);
      if (!anchors) {
        anchors = buildReviewAnchors(entry.path, entry.old_path ?? null, entry.diff);
        byPath.set(entry.path, anchors);
      }
      return currentReviewThread(target, owner.sessionId, anchors);
    } });
  };
}

const unavailableComment = 'This comment or its diff changed. Check Review for the latest version.';
const unavailableCommits = 'Cannot compare committed changes. Open the repository root and choose an available base branch.';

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
  open: displayed,
  commentProject,
  lastTurns,
  imageCurrent,
  sessionId,
  sessionCreatedAt,
  fileMemory,
  draftMemory,
  revealComment,
  workspacePath,
  navigation,
  prepareMention: prepareWorkspaceMention,
  keymap,
  readingKeys = false,
  change,
  toolJump,
  fileRequest,
  onShowAll,
  refreshKey,
  onClose,
  onQuote,
  expanded: controlledExpanded,
  onExpandedChange,
  onCountChange,
  onCommentsChange,
  onReviewRead,
  reviewWatch,
  reviewWatchUnavailable,
}: ReviewPanelProps) {
  const [phase, setPhase] = useState<ReviewPhase>('idle');
  // All native panels require the active owner's approval. A plain browser
  // preview has no native bridge or save dialog. Never reuse its response
  // after a bridge appears, or vice versa.
  const native = isTauri();
  const workspace = workspacePath ?? '';
  const owner = useMemo(() => ({ sessionId, workspace, createdAt: sessionCreatedAt }),
    [sessionId, workspace, sessionCreatedAt]);
  const [folderScope, setFolderScope] = useState<{
    owner: typeof owner; change: typeof change; choices: string[]; initial: { folder: string; revision: number };
  } | null>(null);
  const scoped = displayed && !fileRequest && folderScope?.owner === owner &&
    (!change || folderScope.change === change) ? folderScope : null;
  const [turnScope, setTurnScope] = useState<{
    owner: typeof owner | null; change?: typeof change; reveal?: typeof revealComment; blocked: ReviewSource[];
  }>();
  const turnOpen = !!turnScope && displayed && !fileRequest && !scoped &&
    (!change || turnScope.change === change) && (!revealComment || turnScope.reveal === revealComment);
  const canReadTurn = !!lastTurns && !!sessionId && native && Number.isSafeInteger(sessionCreatedAt) &&
    commentProject?.workspace === workspace;
  const sameTurnOwner = turnScope?.owner === owner;
  const savedTurn = useMemo(() => turnOpen && sameTurnOwner && canReadTurn
    ? reviewTurn(lastTurns, workspace, sessionId) : null, [turnOpen, sameTurnOwner, canReadTurn, lastTurns, owner]);
  const open = displayed && !scoped && !turnOpen;
  const returnToSource = useRef<ReviewSource | null>(null);
  useLayoutEffect(() => {
    if (!turnOpen && turnScope) setTurnScope(undefined);
    else if (turnScope?.owner && !sameTurnOwner) setTurnScope({ owner: null, blocked: [] });
    if (!displayed) returnToSource.current = null;
  }, [displayed, turnOpen, turnScope, sameTurnOwner]);
  const backFromFolder = useRef(false);
  useLayoutEffect(() => {
    if (!scoped && folderScope) setFolderScope(null);
  }, [scoped, folderScope]);
  // An approval scoped to one Files row cannot be reused for a full read.
  const quoteScope = useMemo(() => ({}), [owner, fileRequest, native]);
  const preparedComment = useRef<{ request: ReviewCommentRequest; result: SessionReview } | null>(null);
  const [revealing, setRevealing] = useState<ReviewCommentRequest | null>(null);
  const sourceOwner = useRef(owner);
  const [payload, setPayload] = useState<{
    review: SessionReview; file?: FilesReviewRequest; native: boolean; owner: typeof owner; display?: object;
  } | null>(null);
  const result = payload && payload.owner === owner && payload.native === native &&
    payload.file === fileRequest ? payload.review : null;
  const [error, setError] = useState('');
  const [selectedPath, setSelectedPath] = useState<string | null>(null);
  // T68: source + explicit base are per-open-drawer state; reset on close,
  // reopen and session change (default: Session / automatic base).
  const [source, setSource] = useState<ReviewSource>('session');
  const historical = source === 'committed';
  const prepareMention = historical ? undefined : prepareWorkspaceMention;
  const [base, setBase] = useState<string | null>(null);
  // T102: per-open-drawer `Ignore whitespace` preference (default off, never
  // persisted). It only takes effect on the Git-backed sources; the Session
  // snapshot source disables the toggle with an honest hint and never sends
  // the flag. Reset on close/reopen, session/workspace change.
  const [ignoreWhitespace, setIgnoreWhitespace] = useState(false);
  // T102: in-memory "Inline changes" (word highlights) toggle, default on.
  // Reset on close/reopen, session/workspace change; never persisted.
  const [inlineChanges, setInlineChanges] = useState(true);
  const whitespaceSupported = reviewSupportsIgnoreWhitespace(source);
  const whitespaceActive = reviewIgnoreWhitespaceActive(ignoreWhitespace, source);
  const view = useMemo(() => ({
    owner, source, base: reviewUsesBase(source) ? base : null, whitespace: whitespaceActive,
  }), [owner, source, base, whitespaceActive]);
  const loadedFor = useRef<{ view: typeof view; refreshKey: number; reloadKey: number } | null>(null);
  // A historical file and a working file can have identical names and
  // contents. Do not lend old actions to the newly selected comparison.
  const review = (historical || result?.source === 'committed') && loadedFor.current?.view !== view ? null : result;
  const folderChoices = useMemo(() => native && !fileRequest && review?.source === 'uncommitted'
    ? untrackedChoices(review.files) : [], [native, fileRequest, review]);
  // T77: all local review comments (every workspace) + per-workspace view.
  const [composer, setComposer] = useState<ReviewComposerState | null>(null);
  const [confirmDeleteId, setConfirmDeleteId] = useState<string | null>(null);
  const pinnedComment = !!(composer || confirmDeleteId);
  // A finished turn can request a refresh while typing. Keep the exact
  // displayed diff and its anchors until the user finishes this comment.
  const displayRefresh = pinnedComment && open && review && loadedFor.current?.view === view
    ? loadedFor.current.refreshKey : refreshKey;
  const commentScope = useMemo(() => open && phase === 'ready' && review && selectedPath ? {} : null,
    [open, phase, review, sessionId, workspace, source, base, whitespaceActive, selectedPath, refreshKey,
      composer, confirmDeleteId]);
  const {
    comments: allComments, current: allCommentsRef, write: writeComments, busy: savingComment,
    warning: storageWarning, repair: repairComments, recovery, recovered, hasBackup,
  } = useReviewCommentStorage(commentScope, composer, confirmDeleteId);
  // A write in this window does not dispatch a storage event here.
  useLayoutEffect(() => { onCommentsChange?.(allComments); }, [allComments, storageWarning, onCommentsChange]);
  const noteScope = useMemo(() => ({ workspacePath: workspace, sessionId, source,
    ...commentComparison(source, review?.base, review?.current_branch, whitespaceActive),
  }), [workspace, sessionId, source, review, whitespaceActive]);
  const workspaceComments = useMemo(
    () => commentsForWorkspace(allComments, workspace).filter(note => sameReviewComparison(note, noteScope)),
    [allComments, workspace, noteScope],
  );
  const [showComments, setShowComments] = useState(true);
  // T97: "Show resolved" filter (default on) and which resolved threads are
  // expanded from their compact bar. Both are in-memory, per panel session:
  // reset on close/reopen, session/workspace switch, source/base switch and
  // file switch (never persisted).
  const [showResolved, setShowResolved] = useState(true);
  const [expandedResolved, setExpandedResolved] = useState<ReadonlySet<string>>(
    () => new Set<string>(),
  );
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
  // Only the pending save may clear this flag. A source switch or close
  // can happen while the native dialog is still resolving.
  const waitingForExport = !!fileRequest && patchBusy;
  const [focusRequest, setFocusRequest] = useState<
    | { kind: 'line'; key: string }
    | { kind: 'comment'; commentId: string; action: string }
    | { kind: 'thread'; rootId: string; action: string }
    | { kind: 'staged'; request: ReviewCommentRequest }
    | null
  >(null);
  const panelRef = useRef<HTMLElement | null>(null);
  useLayoutEffect(() => {
    if (!open || !returnToSource.current) return;
    const target = returnToSource.current;
    returnToSource.current = null;
    if (document.activeElement === document.body && !document.querySelector('[aria-modal=true], dialog[open]')) {
      panelRef.current?.querySelector<HTMLElement>('[data-review-source="' + target + '"]')?.focus({ preventScroll: true });
    }
  }, [open]);
  useLayoutEffect(() => {
    if (!backFromFolder.current || !open) return;
    backFromFolder.current = false;
    if (document.activeElement === document.body && !document.querySelector('[aria-modal=true], dialog[open]')) {
      panelRef.current?.querySelector<HTMLElement>('[data-review-source="uncommitted"]')?.focus({ preventScroll: true });
    }
  }, [open]);
  const recoveryToggle = useRef<HTMLButtonElement | null>(null);
  const textareaRef = useRef<HTMLTextAreaElement | null>(null);
  const cancelDeleteRef = useRef<HTMLButtonElement | null>(null);
  // T61: Review can temporarily take the full workbench width so long paths and
  // wide diffs are readable. T72 controls this from App (the dock itself gets
  // the `is-expanded` width); the local state keeps standalone renders working.
  const [uncontrolledExpanded, setUncontrolledExpanded] = useState(false);
  const expanded = controlledExpanded ?? uncontrolledExpanded;
  const widthKey = reviewExpansionShortcut(keymap);
  const onExpandedChangeRef = useRef(onExpandedChange);
  onExpandedChangeRef.current = onExpandedChange;
  const changeExpanded = useCallback((next: boolean) => {
    setUncontrolledExpanded(next);
    onExpandedChangeRef.current?.(next);
  }, []);
  const onCountChangeRef = useRef(onCountChange);
  onCountChangeRef.current = onCountChange;
  const [capture, setSelectionQuote] = useState<{ scope: symbol; quote: ReviewSelectionQuote } | null>(null);
  const [reloadKey, setReloadKey] = useState(0);
  // Only a deliberate step can consume a page ticket. A refresh, another
  // comparison or a return to this tab always starts a new review.
  const pageRoute = useMemo(() => Symbol(),
    [open, view, displayRefresh, change, fileRequest, native, waitingForExport, fileMemory]);
  const [step, setStep] = useState<{
    route: symbol; key: number; direction: 'previous' | 'next'; number: number;
  } | null>(null);
  const pageRead = step?.route === pageRoute && step.key === reloadKey ? step : null;
  const pendingPage = useRef<typeof step>(null);
  const pager = useRef<HTMLDivElement>(null);
  const retry = useRef<HTMLButtonElement>(null);
  useLayoutEffect(() => {
    if (pageRead && phase === 'loading') return;
    const restore = pageRead && pendingPage.current === pageRead;
    pendingPage.current = null;
    if (!restore || document.activeElement !== panelRef.current || getContextMenuRequest() ||
        document.querySelector('[aria-modal="true"], dialog[open]')) return;
    const target = phase === 'error' ? retry.current :
      pager.current?.querySelector<HTMLButtonElement>('[data-direction="' + pageRead.direction + '"]:enabled') ??
      pager.current?.querySelector<HTMLButtonElement>('button:enabled');
    target?.focus({ preventScroll: true });
  }, [pageRead, phase]);
  const errorDetails = useRef<HTMLDetailsElement>(null);
  // A retry or source change can settle within a single paint. Never carry
  // permission to display diagnostics from the preceding failure.
  useLayoutEffect(() => {
    if (errorDetails.current) errorDetails.current.open = false;
  }, [open, view, fileRequest, displayRefresh, reloadKey, error]);
  const imageChanged = useRef<(() => void) | null>(null);
  const findChanged = useRef<(() => void) | null>(null);
  const watched = useMemo(() => {
    const files = watchReviewFiles(workspace);
    let changed = false;
    return { ...files, get dirty() { return changed; }, record(event: Parameters<typeof files.record>[0]) {
      changed = true;
      files.record(event);
      imageChanged.current?.();
      findChanged.current?.();
    } };
  }, [open, view, displayRefresh, reloadKey]);
  useLayoutEffect(() => {
    if (!reviewWatch || !open) return;
    reviewWatch.current = watched;
    return () => { if (reviewWatch.current === watched) reviewWatch.current = null; };
  }, [open, reviewWatch, watched]);
  // A pinned draft can delay a requested refresh. Its old lines are still
  // visible, but no longer constitute a fresh comparison for a staged quote.
  useLayoutEffect(() => {
    if (open && displayRefresh !== refreshKey) {
      followReviewRead(owner, onReviewRead, view, fileRequest?.target.path)();
    }
  }, [open, displayRefresh, refreshKey, owner, view, fileRequest, onReviewRead]);
  const requestRef = useRef(0);
  // Review stays mounted behind the other tabs. Coming back is a new
  // display even when every path and refresh counter appears unchanged.
  const toolDisplay = useMemo(() => ({}), [open, view, displayRefresh, reloadKey, toolJump?.authority]);
  const consumedChange = useRef<ToolChangeRequest | undefined>(undefined);
  const [destination, setDestination] = useState<{ request: ToolChangeRequest; key: string | null } | null>(null);
  const listRef = useRef<HTMLDivElement | null>(null);
  const pathInput = useRef<HTMLInputElement | null>(null);
  const [pathQuery, setPathQuery] = useState('');
  const [folders, setFolders] = useState(false);
  const composingPath = useRef(false);
  const [pathComposition, setPathComposition] = useState<string | null>(null);
  useLayoutEffect(() => {
    composingPath.current = false;
    setPathQuery('');
    setPathComposition(null);
    setFolders(false);
  }, [open, owner, source, base, fileRequest]);
  useLayoutEffect(() => {
    setComposer(null);
    setConfirmDeleteId(null);
  }, [fileRequest, native]);
  const diffRef = useRef<HTMLDivElement | null>(null);
  const hunkStep = useRef<HunkStep | null>(null);
  // Read-only diffs share presentation only, never the live file's ref,
  // callback targets or comment and copy actions.
  const savedDiffRef = useRef<HTMLDivElement | null>(null);
  const contentRevision = useMemo(() => Symbol(), [view, review, selectedPath, refreshKey, reloadKey]);
  const layout = useReviewLayout(open ? diffRef : savedDiffRef, open && phase === 'ready', !open, contentRevision);

  useLayoutEffect(() => {
    if (fileMemory) retireReviewChoices(fileMemory, owner);
  }, [fileMemory, owner]);

  // Reset the source. Only a fresh result for this owner can restore a row.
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
    setShowResolved(true);
    setExpandedResolved(new Set<string>());
    setCollapsedPaths(new Set<string>());
    // T102: toggles are per open drawer/session, never persisted.
    setIgnoreWhitespace(false);
    setInlineChanges(true);
  }, [owner, changeExpanded]);

  // Closing drops the displayed selection, source, base and expansion.
  useEffect(() => {
    if (!displayed) {
      setSelectedPath(null);
      changeExpanded(false);
      setSource('session');
      setBase(null);
      setComposer(null);
      setConfirmDeleteId(null);
      setShowResolved(true);
      setExpandedResolved(new Set<string>());
      setCollapsedPaths(new Set<string>());
      setIgnoreWhitespace(false);
      setInlineChanges(true);
    }
  }, [displayed, changeExpanded]);

  // Switching source or base clears the previous view's selection.
  useEffect(() => {
    setSelectedPath(null);
    setComposer(null);
    setConfirmDeleteId(null);
    setShowResolved(true);
    setExpandedResolved(new Set<string>());
    setCollapsedPaths(new Set<string>());
  }, [source, base]);

  // T102: turning the whitespace filter on/off changes which lines exist, so
  // collapse, composer and expanded-thread state reset; the selected file is
  // preserved by the fetch below when it is still in the filtered review, and
  // comments stay saved (their anchors recompute → changed/detached).
  useEffect(() => {
    setComposer(null);
    setConfirmDeleteId(null);
    setExpandedResolved(new Set<string>());
    setCollapsedPaths(new Set<string>());
  }, [whitespaceActive]);

  // File navigation is pinned during comment editing. A refreshed review
  // can still remove the editor's file. Never attach it to a different one.
  useEffect(() => {
    setComposer(null);
    setConfirmDeleteId(null);
    setExpandedResolved(new Set<string>());
  }, [selectedPath]);

  // Fetch whenever the drawer opens, the session changes, the source/base
  // changes, or the shell asks for a refresh. Stale responses (quick session
  // switches, repeated refreshes, rapid source switches) are dropped by the
  // request sequence.
  useEffect(() => {
    if (!open) {
      if (!scoped) consumedChange.current = undefined;
      setDestination(null);
      return;
    }
    if (sourceOwner.current !== owner) {
      sourceOwner.current = owner;
      // Wait for the Session reset instead of issuing the previous chat's
      // Git comparison once against the new project.
      if (source !== 'session' || base !== null) return;
    }
    // A closed Review only opens after one guarded read found the exact
    // comment. Consume that approval once without issuing a second read.
    const prepared = preparedComment.current;
    preparedComment.current = null;
    if (prepared && prepared.request === revealComment && prepared.request.valid() &&
        !fileRequest && prepared.request.target.scope === quoteScope &&
        prepared.request.target.source === source && prepared.request.target.base === base &&
        prepared.request.target.whitespace === whitespaceActive) {
      const { result, request } = prepared;
      loadedFor.current = { view, refreshKey: displayRefresh, reloadKey };
      setDestination(null);
      setPayload({ review: result, native, owner });
      setError('');
      setPhase('ready');
      setSelectedPath(request.target.path);
      setRevealing(request);
      return;
    }
    if (fileRequest) {
      if ((review && pinnedComment) || waitingForExport) return;
      if (!matchesFilesRequest(fileRequest, sessionId, workspace)) {
        setPayload(null);
        setError(unavailableFileReview);
        setPhase('error');
        setSelectedPath(null);
        return;
      }
      if (source !== 'uncommitted' || base !== null || ignoreWhitespace) {
        setSource('uncommitted');
        setIgnoreWhitespace(false);
        setBase(null);
        return;
      }
    }
    const requested = !fileRequest && change && change !== consumedChange.current &&
      change.sessionId === sessionId && change.workspace === workspace ? change : undefined;
    if (requested && (composer || confirmDeleteId || patchBusyRef.current)) {
      consumedChange.current = requested;
      emitToast('info', patchBusyRef.current ? 'Finish exporting the patch first' : 'Save or cancel the comment first');
      return;
    }
    setDestination(null);
    if (requested) {
      // Escape works during a slow load. Moving focus elsewhere opts out
      // of the eventual focus transfer to the line.
      if (document.activeElement === requested.anchor) panelRef.current?.focus({ preventScroll: true });
      if (source !== 'session' || base !== null) {
        setSource('session');
        setBase(null);
        return;
      }
      // This is movement within the displayed result, like picking a row
      // in its file list. Never transfer marks or permissions to a new read.
      if (review && currentToolPatch(requested) && !collapsedPaths.has(requested.target.path)) {
        const key = resolveToolChange(review, requested);
        if (key) {
          consumedChange.current = requested;
          setDestination({ request: requested, key });
          setSelectedPath(requested.target.path);
          return;
        }
      }
    }
    const sequence = requestRef.current + 1;
    requestRef.current = sequence;
    if (source === 'session' && sessionId === null) {
      followReviewRead(owner, onReviewRead, view)();
      setPayload(null);
      setError('');
      setPhase('ready');
      setSelectedPath(null);
      return;
    }
    let cancelled = false;
    const observed = followReviewRead(owner, onReviewRead, view, fileRequest?.target.path);
    setPhase('loading');
    setError('');
    if (native !== isTauri()) {
      observed();
      setPayload(null);
      setError('The review changed. Refresh Review and try again.');
      setPhase('error');
      return;
    }
    // A display read and a path-scoped Files read use distinct host guards.
    const requestBase = view.base;
    const pending = pageRead
      ? (review && pendingPage.current === pageRead && native && !fileRequest && !requested
        ? reviewPage(review, pageRead.direction)
        : Promise.reject(new Error('Refresh Review and try again.')))
      : fileRequest
        ? reviewChanges('uncommitted', null, sessionId, false, fileRequest.target)
        : native
          ? reviewChanges(source, requestBase, sessionId, whitespaceActive, undefined, workspace)
          : whitespaceActive
            ? reviewChanges(source, requestBase, sessionId, true)
            : reviewChanges(source, requestBase, sessionId);
    pending
      .then((next) => {
        if (cancelled || requestRef.current !== sequence || (pageRead && pendingPage.current !== pageRead)) return;
        if (historical ? !committedReview(next, requestBase, whitespaceActive) : next.source === 'committed') {
          throw new Error('The requested comparison changed. Refresh Review and try again.');
        }
        if (requested && (next.session_id !== sessionId || (next.source ?? 'session') !== 'session')) {
          observed();
          consumedChange.current = requested;
          setPayload(null);
          setPhase('error');
          setError('This result belongs to a different review.');
          return;
        }
        if (fileRequest && (next.page !== undefined || !exactFileReview(next, fileRequest))) {
          observed();
          setPayload(null);
          setError(unavailableFileReview);
          setPhase('error');
          setSelectedPath(null);
          return;
        }
        observed(next);
        const differentView = loadedFor.current?.view !== view;
        loadedFor.current = { view, refreshKey: displayRefresh, reloadKey };
        setPayload({ review: next, file: fileRequest, native, owner, display: toolDisplay });
        setPhase('ready');
        if (fileRequest) {
          setSelectedPath(fileRequest.target.path);
          return;
        }
        if (requested) {
          consumedChange.current = requested;
          const key = resolveToolChange(next, requested);
          setDestination({ request: requested, key });
          setSelectedPath(key ? requested.target.path : null);
          if (key) setFileCollapsed(requested.target.path, false);
          return;
        }
        const flat = flattenReviewFiles(next.files);
        if (pageRead) {
          const ordered = folders ? folderOrder(flat) ?? flat : flat;
          const matching = reviewPaths(ordered, null, pathQuery);
          setSelectedPath(matching.files[0]?.path ?? null);
          setCollapsedPaths(new Set());
          setExpandedResolved(new Set());
          return;
        }
        const remembered = fileMemory && recallReviewFile(fileMemory, view, next);
        setSelectedPath((previous) => {
          if (differentView && remembered) return remembered;
          return previous !== null && flat.some((file) => file.path === previous)
            ? previous
            : (remembered ?? flat[0]?.path ?? null);
        });
      })
      .catch((reason: unknown) => {
        if (cancelled || requestRef.current !== sequence || (pageRead && pendingPage.current !== pageRead)) return;
        observed();
        if (requested) consumedChange.current = requested;
        setPhase('error');
        if (fileRequest || pageRead) {
          setPayload(null);
          setSelectedPath(null);
        }
        setError(pageRead ? '' : fileRequest ? unavailableFileReview : historical ? unavailableCommits : describeReviewError(reason));
      });
    return () => {
      cancelled = true;
      observed();
    };
  }, [open, view, displayRefresh, reloadKey, change, fileRequest, native, waitingForExport, fileMemory, pageRead]);

  useLayoutEffect(() => {
    if (!open || !fileRequest || fileRequest.anchor !== document.activeElement) return;
    panelRef.current?.focus({ preventScroll: true });
  }, [open, fileRequest]);
  useLayoutEffect(() => {
    if (open && fileRequest && review && phase === 'ready' && document.activeElement === panelRef.current) {
      diffRef.current?.focus({ preventScroll: true });
    }
  }, [open, fileRequest, review, phase]);

  // T72: surface the changed-file count for the dock's Review tab badge. The
  // last known count stays while a refetch is in flight; zero hides the badge.
  const changedFileCount = turnOpen ? savedTurn?.files.length ?? null :
    !fileRequest && review !== null && !review.page ? review.files.length : null;
  useEffect(() => {
    onCountChangeRef.current?.(changedFileCount);
  }, [changedFileCount]);

  const canOpenFile = open && phase === 'ready' && loadedFor.current?.view === view &&
    (!sessionId || review?.session_id === sessionId);
  // A pending refresh keeps the last result in memory after removing its
  // rows. Retire actions at the read boundary, even on an identical reply.
  const readySelection = canOpenFile && !!selectedPath && !collapsedPaths.has(selectedPath) &&
    loadedFor.current?.refreshKey === refreshKey && loadedFor.current?.reloadKey === reloadKey;
  const selectionScope = useMemo(() => readySelection ? Symbol() : null,
    [readySelection, contentRevision, layout.split]);
  const selectionQuote = capture?.scope === selectionScope ? capture.quote : null;
  const selectionActivation = useReviewActivation(useMemo(() => Symbol(), [selectionScope, selectionQuote]));

  // T49: track a live selection inside the diff body so the header Quote
  // action enables only when there is something honest to quote. The shared
  // floating button resolves the same selection independently; both paths go
  // through `onQuote` → App's `handleAddQuote` (cap/dedupe/limit/compose).
  useEffect(() => {
    if (!selectionScope) {
      setSelectionQuote(null);
      return;
    }
    const recompute = () => {
      const next = resolveReviewQuoteSelection(reviewTextSelection(diffRef.current));
      setSelectionQuote((previous) => {
        if (next === null) return null;
        return previous?.scope === selectionScope && sameReviewActions(previous.quote, next)
          ? previous : { scope: selectionScope, quote: next };
      });
    };
    recompute();
    document.addEventListener('selectionchange', recompute);
    return () => document.removeEventListener('selectionchange', recompute);
  }, [selectionScope]);

  const quoteSelectedDiff = useCallback(() => {
    const current = resolveReviewQuoteSelection(reviewTextSelection(diffRef.current));
    if (!selectionQuote || !current || !sameReviewSelection(selectionQuote, current)) {
      setSelectionQuote(null);
      return;
    }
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
  const flat = useMemo(() => flattenReviewFiles(files), [files]);
  const incomplete = review?.totals.truncated || (review?.totals.files ?? 0) > flat.length ||
    flat.some(file => file.truncated);
  const indices = useMemo(() => firstFileIndices(flat), [flat]);
  const activeIndex = selectedPath === null ? -1 : indices.get(selectedPath) ?? -1;
  const selected = flat[activeIndex] ?? null;
  // The presentation order affects local browsing only. Search, export,
  // comments and approvals keep the original loaded review and its order.
  const ordered = useMemo(() => fileRequest ? null : folderOrder(flat), [flat, fileRequest]);
  const byFolder = !!ordered && folders;
  const browseFiles = byFolder ? ordered : flat;
  const paths = useMemo(() => reviewPaths(browseFiles, selected, pathQuery), [browseFiles, selected, pathQuery]);
  const groups = useMemo(() => byFolder ? [] : groupReviewFiles(paths.files), [byFolder, paths.files]);
  const inList = paths.index >= 0;
  const showFilter = !fileRequest && (flat.length > 1 || !!pathQuery);
  // Review progress belongs to this displayed result, never a file name.
  // A new response, owner, filter that changes the patch, or source clears it.
  const markScope = useMemo(() => canOpenFile && !fileRequest && !incomplete &&
    review && flat.length === review.totals.files && flat.length <= 200 && indices.size === flat.length &&
    loadedFor.current?.refreshKey === refreshKey && loadedFor.current?.reloadKey === reloadKey &&
    (!native || review.review_ticket) ? {} : null,
  [canOpenFile, fileRequest, incomplete, view, review, flat, indices, refreshKey, reloadKey, native]);
  const [checked, setChecked] = useState<{ scope: object; indices: Set<number> }>();
  useLayoutEffect(() => { setChecked(undefined); }, [markScope]);
  const reviewed = checked && checked.scope === markScope ? checked.indices : undefined;
  const progress = (reviewed?.size ?? 0) + ' of ' + flat.length + (flat.length === 1 ? ' file reviewed' : ' files reviewed');

  const mentionReady = !historical && canOpenFile && !expanded && !composer && !confirmDeleteId && !patchBusy;
  const mentions = useFileMention(mentionReady ? prepareMention : undefined, 'review', workspace, flat);

  const selectedCollapsible =
    selected !== null && !selected.binary && selected.diff.length > 0;
  const selectedCollapsed =
    selectedCollapsible && selected !== null && collapsedPaths.has(selected.path);
  // Keep the loaded Review untouched for copy, export and file actions.
  // Only display, line anchors and Find may see extra context.
  const context = useReviewContext(
    native && canOpenFile && loadedFor.current?.refreshKey === displayRefresh && loadedFor.current.reloadKey === reloadKey &&
      !fileRequest && !selectedCollapsed && !whitespaceActive && (!historical || inList) &&
      review?.source === source && (view.base === null || review.base === view.base) ? review : null,
    selected,
    diffRef,
    !!(composer || confirmDeleteId || patchBusy || selectionQuote),
    view,
  );
  const displayDiff = context.view?.diff ?? selected?.diff ?? '';
  // A manual hunk choice belongs to exactly one displayed file. Expanded
  // context can merge several hunks, so never map its index to the original.
  const openHere = !historical && !!navigation && workspace === navigation.workspace;
  const hunkOwner = useMemo(() => Symbol(), [view, review, selected, canOpenFile, fileRequest,
    native, change, refreshKey, reloadKey, selectedCollapsed, context.view, displayDiff, openHere]);
  const copyReview = useButtonCopy(hunkOwner);
  useReviewSelection(diffRef, hunkOwner, readySelection, layout.split);
  const [chosen, setChosen] = useState<{ owner: symbol; hunk: HunkChoice }>();
  const chooseHunk = useCallback((hunk?: HunkChoice) => {
    setChosen(hunk && { owner: hunkOwner, hunk });
  }, [hunkOwner]);
  const currentHunk = chosen?.owner === hunkOwner && !context.view ? chosen.hunk : undefined;
  const fallback = useMemo(() => openHere && selected
    ? reviewFileTarget(selected, workspace, currentHunk) : null, [selected, workspace, openHere, currentHunk]);
  // A → B → A also retires an in-progress press, without replacing the
  // focused button when the user browses the file list.
  const fileRevision = useMemo(() => Symbol(), [hunkOwner, context.pending, markScope, checked]);
  const fileActivation = useReviewActivation(fileRevision);
  const imageReady = !!imageCurrent && native && canOpenFile && inList && !fileRequest && !patchBusy &&
    !pinnedComment && !selectionQuote && loadedFor.current?.refreshKey === refreshKey &&
    loadedFor.current?.reloadKey === reloadKey && commentProject?.workspace === workspace;
  const imageTarget = useMemo(() =>
    imageReady && review && selected?.binary ? reviewImageTarget(view, review, selected) : null,
    [imageReady, view, review, selected, commentProject?.owner]);

  // --- T77: inline review comments -----------------------------------------
  // Anchors come from the selected file's real parsed diff; comments are
  // resolved against them (current / changed / moved / detached) on every
  // render so a refresh (undo, finished turn, source switch) re-evaluates
  // stale anchors instead of showing a comment on the wrong line.
  const selectedAnchors = useMemo(
    () =>
      selected === null
        ? []
        : buildReviewAnchors(selected.path, selected.old_path ?? null, displayDiff),
    [selected, displayDiff],
  );
  const resolvedComments = useMemo(
    () =>
      selected === null
        ? []
        : resolveReviewComments(workspaceComments, selected.path, selectedAnchors, {
            ...noteScope, truncated: selected.truncated,
          }),
    [workspaceComments, selected, selectedAnchors, noteScope],
  );
  // T97: one-level threads (root + replies) for the selected file, then the
  // "Show resolved" filter. ReviewDiff + the detached section only ever see
  // `visibleThreads`, so hiding resolved also removes their gutter markers,
  // counts and detached bars. Resolved threads default to a collapsed summary.
  const threads = useMemo(() => buildReviewThreads(resolvedComments), [resolvedComments]);
  const visibleThreads = useMemo(
    () => (showResolved ? threads : threads.filter((thread) => !thread.resolved)),
    [threads, showResolved],
  );
  const detachedThreads = useMemo(
    () => detachedReviewThreads(visibleThreads),
    [visibleThreads],
  );
  const detachedCommentCount = useMemo(
    () => detachedThreads.reduce((total, thread) => total + thread.commentCount, 0),
    [detachedThreads],
  );
  const fileCommentCounts = useMemo(() => {
    const counts = new Map<string, number>();
    for (const file of files) {
      counts.set(file.path, countCommentsForPath(workspaceComments, file.path));
    }
    return counts;
  }, [files, workspaceComments]);
  const workspaceCommentCount = workspaceComments.length;
  const workspaceCounts = useMemo(
    () => reviewCommentCounts(workspaceComments),
    [workspaceComments],
  );
  // Ids of workspace roots that are currently resolved (for closing a composer
  // or delete confirmation hidden by the "Show resolved" filter).
  const resolvedThreadIds = useMemo(
    () =>
      new Set(
        workspaceComments
          .filter((comment) => !isReviewReply(comment) && comment.resolved === true)
          .map((comment) => comment.id),
      ),
    [workspaceComments],
  );
  // Prune expanded resolved-thread state when a thread disappears (cascade
  // delete, workspace switch, storage reset).
  const workspaceRootKey = useMemo(
    () =>
      workspaceComments
        .filter((comment) => !isReviewReply(comment))
        .map((comment) => comment.id)
        .join('\n'),
    [workspaceComments],
  );
  useEffect(() => {
    setExpandedResolved((previous) => {
      if (previous.size === 0) return previous;
      const roots = new Set(workspaceRootKey.length > 0 ? workspaceRootKey.split('\n') : []);
      const next = new Set(Array.from(previous).filter((id) => roots.has(id)));
      return next.size === previous.size ? previous : next;
    });
  }, [workspaceRootKey]);
  // Keep the editor mounted at the initial click, even when a reversed
  // selection will attach the saved thread to an earlier line.
  const composerAnchorKey =
    composer === null
      ? null
      : composer.mode === 'reply'
        ? (threads.find((thread) => thread.root.comment.id === composer.parentId)?.root.anchor
            ?.key ?? null)
        : composer.mode === 'new' ? composer.targetKey : (composer.anchor?.key ?? null);

  // --- T92: collapse state + patch builds ----------------------------------
  const collapsibleFiles = useMemo(
    () => files.filter((file) => !file.binary && file.diff.length > 0),
    [files],
  );
  const allCollapsed =
    collapsibleFiles.length > 0 &&
    collapsibleFiles.every((file) => collapsedPaths.has(file.path));
  const changeKey = canOpenFile && source === 'session' && destination && destination.request === change &&
    selected?.path === change.target.path ? destination.key : null;
  useLayoutEffect(() => {
    const pane = diffRef.current;
    if (!changeKey || !pane || selectedCollapsed) return;
    const row = pane.querySelector<HTMLElement>('[data-review-change]');
    if (!row || (document.activeElement !== panelRef.current && document.activeElement !== row)) return;
    // Keep the rest of the workbench stationary. A late switch to split
    // layout changes row offsets, so remeasure while this row has focus.
    row.focus({ preventScroll: true });
    // In short windows the entire panel scrolls to keep the toolbar usable.
    const frame = getComputedStyle(pane).overflowY === 'visible' ? panelRef.current : pane;
    if (!frame) return;
    const bounds = frame.getBoundingClientRect();
    const scale = bounds.height / frame.offsetHeight || 1;
    const header = pane.querySelector<HTMLElement>('.review-diff-head')?.offsetHeight ?? 0;
    frame.scrollTop += (row.getBoundingClientRect().top - bounds.top) / scale - header -
      Math.max(0, frame.clientHeight - header - row.offsetHeight) / 3;
  }, [changeKey, destination, layout.split, layout.wrapped, selectedCollapsed]);

  // Patch assembly is pure and bounded by the review payload (≤512 KiB), so a
  // memoized build per review/selection is cheap and keeps buttons' disabled
  // states honest (`disabled` when there is nothing applicable to copy/export).
  const exactPatches = source === 'session' && review?.source === 'session'
    ? review.line_ending_patches : undefined;
  const changedEndings = !!exactPatches && !!selected && Object.hasOwn(exactPatches, selected.path);
  const patchBuild = useMemo(() => buildReviewPatch(files, exactPatches), [files, exactPatches]);
  const filePatchBuild = useMemo(
    () => (selected === null ? null : buildReviewPatch([selected], exactPatches)),
    [selected, exactPatches],
  );
  const patchAvailable = canOpenFile && patchBuild.text.length > 0;
  const page = native && canOpenFile && !fileRequest ? review?.page : undefined;
  const partialPatch = patchAvailable && !fileRequest && incomplete;
  const patchDescription = [partialPatch && 'review-truncation', exactPatches && 'review-line-endings']
    .filter(Boolean).join(' ') || undefined;
  const filePatchAvailable = canOpenFile && filePatchBuild !== null && filePatchBuild.text.length > 0;
  const exportReady = canOpenFile && !fileRequest && !!review && (!native || !!review.review_ticket);
  const exportOwner = useRef<object | null>(null);
  // Invalidate even a switch away and back while the native picker is open.
  // A later mounted panel or new selection cannot inherit a pending save.
  useLayoutEffect(() => {
    exportOwner.current = exportReady ? {} : null;
    return () => { exportOwner.current = null; };
  }, [exportReady, review, source, base, whitespaceActive, refreshKey, reloadKey, selectedPath,
    workspace, sessionId, change, native]);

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

  const draftScope = useMemo(() =>
    canOpenFile && selected && !confirmDeleteId &&
      displayRefresh === refreshKey ? {} : null,
    [canOpenFile, selected, selectedAnchors, selectedCollapsed, confirmDeleteId,
      review, workspace, sessionId, source, base, whitespaceActive, displayRefresh, refreshKey, reloadKey]);
  const discarded = useReviewDraftUndo(draftScope, composer, allComments, textareaRef);
  const commentOwner = useMemo(() => ({}), [draftScope, commentProject?.owner]);

  const frame = useMemo(() => canOpenFile && selected && review ? {
    view, native, single: !!fileRequest, review, file: selected, displayDiff,
    comments: allComments, resolved: resolvedComments, anchors: selectedAnchors,
  } : null, [canOpenFile, selected, review, view, native, fileRequest, displayDiff,
    allComments, resolvedComments, selectedAnchors]);
  const parked = useReviewDraftMemory(draftMemory, frame, composer, textareaRef);
  const [, redrawDrafts] = useState(0);
  const spaceForDraft = useCallback(() => {
    if (!draftMemory) return true;
    if (!validReviewOwner(owner)) {
      emitToast('info', 'Reopen the chat before adding a review comment.');
      return false;
    }
    if (draftMemory.entries.length < MAX_REVIEW_DRAFTS) return true;
    emitToast('info', 'Draft limit reached. Resume or discard an unfinished review comment in this window first.');
    return false;
  }, [draftMemory, owner]);

  const pendingDraftReveal = useRef<ReviewAnchorLine | null>(null);
  const startLineDraft = useCallback((anchor: ReviewAnchorLine) => {
    if (!spaceForDraft()) return false;
    pendingDraftReveal.current = anchor;
    setShowComments(true);
    setConfirmDeleteId(null);
    setComposer({
      mode: 'new',
      anchor,
      targetKey: anchor.key,
      commentId: null,
      replyToId: null,
      parentId: null,
      detailLabel: reviewCommentLineLabel(anchor),
      body: '',
      error: '',
    });
    return true;
  }, [spaceForDraft]);

  const allowSelectionComment = !!draftScope && !pinnedComment && !savingComment && !patchBusy &&
    !context.pending && !selectedCollapsed && !selected?.truncated;
  useLayoutEffect(() => {
    const pane = diffRef.current;
    if (!pane || !allowSelectionComment) return;
    let index: ReturnType<typeof indexReviewRanges> | undefined;
    return registerCommentPane(pane, {
      owner: {},
      select: (first, last) => {
        index ??= indexReviewRanges(selectedAnchors);
        return index(first, last);
      },
      open: anchor => {
        if (getContextMenuRequest() || document.querySelector('[aria-modal="true"], dialog[open]')) return false;
        return startLineDraft(anchor);
      },
    });
  }, [allowSelectionComment, draftScope, selectedAnchors, layout.split, startLineDraft]);

  useEffect(() => {
    const anchor = pendingDraftReveal.current;
    pendingDraftReveal.current = null;
    if (!anchor || composer?.anchor !== anchor || document.activeElement !== textareaRef.current) return;
    textareaRef.current?.scrollIntoView?.({ block: 'nearest', inline: 'nearest' });
  }, [composer]);

  function keepDraft() {
    if (!discarded.dirty) return false;
    emitToast('info', 'Save or cancel the comment first');
    textareaRef.current?.focus();
    return true;
  }

  function dismissDraft(cancel = false) {
    // Hiding a thread is reversible even after leaving the panel or the
    // short Undo timer expires. Only Cancel explicitly discards its text.
    if (cancel) parked.clear();
    discarded.remember(parked.current());
    setComposer(null);
  }

  // A pristine editor needs no Undo, but must not survive as a hidden
  // editor when an action removes or replaces its line.
  function canReplaceEditor() {
    if (keepDraft()) return false;
    setComposer(null);
    setConfirmDeleteId(null);
    return true;
  }

  function undoDismissal() {
    if (patchBusy || savingComment || getContextMenuRequest() ||
        document.querySelector('[aria-modal="true"], dialog[open]')) return;
    if (!discarded.hidden && !spaceForDraft()) return;
    const draft = discarded.undo?.();
    if (!draft) return;
    if (discarded.hidden) {
      if (parked.resume(discarded.hidden)) reopenDraft(draft);
    } else {
      const error = parked.keep(draft);
      reopenDraft(error ? { ...draft, error } : draft);
    }
  }

  function reopenDraft(draft: ReviewComposerState) {
    const root = draft.parentId ?? draft.commentId;
    if (root !== null && resolvedThreadIds.has(root)) {
      setShowResolved(true);
      setExpandedResolved(previous => new Set(previous).add(root));
    }
    setShowComments(true);
    setComposer(draft);
  }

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
    if (focusRequest.kind === 'staged') {
      const { request } = focusRequest;
      const target = request.target;
      const cards = Array.from(panelRef.current?.querySelectorAll<HTMLElement>('[data-review-comment-id]') ?? [])
        .filter(card => card.dataset.reviewCommentId === target.comment.id);
      const card = cards[0];
      const current = request === revealComment && request.valid() && open && canOpenFile &&
        selected?.path === target.path && !pinnedComment && !patchBusy && !savingComment &&
        target.scope === quoteScope && cards.length === 1 && card?.dataset.reviewCommentStatus === 'current' &&
        card.isConnected && !card.closest('[hidden], [inert]') && savedReviewTarget(target, allCommentsRef.current);
      setFocusRequest(null);
      request.finish(current ? undefined : unavailableComment);
      if (current) {
        card.focus({ preventScroll: true });
        card.scrollIntoView?.({ block: 'center', inline: 'nearest' });
      }
      return;
    }
    let node: HTMLButtonElement | null = null;
    if (focusRequest.kind === 'line') {
      node = panelRef.current?.querySelector<HTMLButtonElement>(
        `[data-review-comment-button="${focusRequest.key}"]`,
      ) ?? null;
    } else {
      // Stored IDs are data, never CSS selectors.
      const attr = focusRequest.kind === 'comment' ? 'data-review-comment-id' : 'data-review-thread-id';
      const id = focusRequest.kind === 'comment' ? focusRequest.commentId : focusRequest.rootId;
      const target = Array.from(panelRef.current?.querySelectorAll('[' + attr + ']') ?? [])
        .find(element => element.getAttribute(attr) === id);
      node = target?.querySelector<HTMLButtonElement>(`[data-review-comment-action="${focusRequest.action}"]`) ?? null;
    }
    node?.focus({ preventScroll: true });
    // A short dock scrolls as a whole. Keep a returning gutter or action
    // visible above the sticky Undo notice without moving the workbench.
    const panel = panelRef.current;
    const notice = panel?.querySelector<HTMLElement>('[data-review-discarded]');
    if (panel && node && notice && getComputedStyle(notice).position === 'sticky') {
      const scale = panel.getBoundingClientRect().height / panel.offsetHeight || 1;
      const covered = node.getBoundingClientRect().bottom - notice.getBoundingClientRect().top;
      if (covered >= 0) panel.scrollTop += Math.ceil(covered / scale) + 5;
    }
    setFocusRequest(null);
  }, [focusRequest]);

  // Workspace notes can be made on the currently displayed patch while
  // additional context is pending. Opening one cancels that expansion.
  const lineReady = open && phase === 'ready' && loadedFor.current?.view === view && !savingComment && !patchBusy &&
    loadedFor.current?.refreshKey === refreshKey && loadedFor.current?.reloadKey === reloadKey;
  const openComposerForLine = (anchor: ReviewAnchorLine, extend = false) => {
    if (!lineReady) return;
    if (extend && composer) {
      const span = composer.mode === 'new' && selected && !selected.truncated
        ? indexReviewRanges(selectedAnchors)(composer.targetKey, anchor.key)
        : null;
      if (span && span !== 'limit') {
        updateDraft({ ...composer, anchor: span, detailLabel: reviewCommentLineLabel(span), rangeHint: undefined });
      } else {
        const rangeHint = composer.mode !== 'new' ? 'Only new comments can select a range.'
          : selected?.truncated ? 'Ranges are unavailable on a truncated diff.'
          : span === 'limit' ? `Choose a shorter range of at most ${MAX_REVIEW_COMMENT_LINE_TEXT} characters.`
          : 'Choose consecutive lines on the same side of one diff hunk.';
        setComposer({ ...composer, rangeHint });
      }
      textareaRef.current?.focus();
      return;
    }
    if (composer !== null && composer.mode === 'new' && composer.targetKey === anchor.key) {
      textareaRef.current?.focus();
      return;
    }
    if (keepDraft()) return;
    startLineDraft(anchor);
  };

  const startEditComment = (comment: ReviewComment, anchor: ReviewAnchorLine | null) => {
    if (composer?.commentId !== comment.id && (keepDraft() || !spaceForDraft())) return;
    setShowComments(true);
    setConfirmDeleteId(null);
    const reply = isReviewReply(comment);
    // T97: a reply's edit composer renders inside its own card (like detached
    // edits) with its own target key; roots keep the T77 anchor/detached keys.
    const targetKey = reply
      ? `edit:${comment.id}`
      : anchor !== null
        ? anchor.key
        : `detached:${comment.id}`;
    if (composer !== null && composer.mode === 'edit' && composer.commentId === comment.id) {
      textareaRef.current?.focus();
      return;
    }
    setComposer({
      mode: 'edit',
      anchor: reply ? null : anchor,
      targetKey,
      commentId: comment.id,
      replyToId: null,
      parentId: reply ? reviewThreadRootId(comment) : null,
      detailLabel: reviewCommentLineLabel(comment),
      body: comment.body,
      error: '',
    });
  };

  const startReplyComment = (target: ReviewComment, root: ReviewComment) => {
    if (composer?.replyToId !== target.id && (keepDraft() || !spaceForDraft())) return;
    setShowComments(true);
    setConfirmDeleteId(null);
    const rootId = root.id;
    // Replying inside a resolved thread expands it so the composer is visible.
    setExpandedResolved((previous) => {
      if (previous.has(rootId)) return previous;
      const next = new Set(previous);
      next.add(rootId);
      return next;
    });
    const targetKey = `reply:${rootId}`;
    if (composer !== null && composer.mode === 'reply' && composer.parentId === rootId) {
      if (composer.replyToId !== target.id) {
        setComposer({ ...composer, replyToId: target.id, error: '' });
      }
      textareaRef.current?.focus();
      return;
    }
    setComposer({
      mode: 'reply',
      anchor: null,
      targetKey,
      commentId: null,
      replyToId: target.id,
      parentId: rootId,
      detailLabel: reviewCommentLineLabel(root),
      body: '',
      error: '',
    });
  };

  /** Root id of the thread a composer belongs to (null for a new root comment). */
  const composerThreadRoot = (active: ReviewComposerState | null): string | null => {
    if (active === null) return null;
    if (active.mode === 'reply') return active.parentId;
    if (active.mode === 'edit' && active.commentId !== null) {
      const target = allCommentsRef.current.find((comment) => comment.id === active.commentId);
      return target === undefined ? null : reviewThreadRootId(target);
    }
    return null;
  };

  const cancelComposer = () => {
    const active = composer;
    if (active === null) return;
    dismissDraft(true);
    if (active.mode === 'reply') {
      if (active.replyToId !== null) {
        setFocusRequest({ kind: 'comment', commentId: active.replyToId, action: 'reply' });
      }
      return;
    }
    if (active.mode === 'edit' && active.commentId !== null) {
      const target = allCommentsRef.current.find((comment) => comment.id === active.commentId);
      if (target !== undefined && isReviewReply(target)) {
        setFocusRequest({ kind: 'comment', commentId: active.commentId, action: 'edit' });
        return;
      }
    }
    if (active.anchor !== null) {
      setFocusRequest({ kind: 'line', key: active.mode === 'new' ? active.targetKey : active.anchor.key });
    } else {
      diffRef.current?.focus({ preventScroll: true });
    }
  };

  function updateDraft(next: ReviewComposerState) {
    const error = parked.keep(next);
    setComposer(error && composer ? { ...composer, error } : next);
  }

  const saveComposer = () => writeComments(commitComments => {
    const active = composer;
    if (active === null) return;
    if (active.mode === 'reply') {
      if (active.parentId === null || active.replyToId === null) {
        setComposer({ ...active, error: REVIEW_COMMENT_ERRORS.missing });
        return;
      }
      const result = replyToComment(
        allCommentsRef.current,
        {
          targetId: active.replyToId,
          body: active.body,
          scope: noteScope,
        },
        { id: nextReviewCommentId(), now: Date.now() },
      );
      if (!result.ok) {
        setComposer({ ...active, error: result.message });
        textareaRef.current?.focus();
        return;
      }
      if (!commitComments(result.comments)) return;
      setShowComments(true);
      const rootId = active.parentId;
      setExpandedResolved((previous) => {
        if (previous.has(rootId)) return previous;
        const next = new Set(previous);
        next.add(rootId);
        return next;
      });
      parked.clear();
      setComposer(null);
      setFocusRequest({ kind: 'comment', commentId: result.reply.id, action: 'reply' });
      return;
    }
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
      const target = allCommentsRef.current.find((comment) => comment.id === commentId);
      const editingReply = target !== undefined && isReviewReply(target);
      if (result.changed && !commitComments(result.comments)) return;
      parked.clear();
      setComposer(null);
      if (editingReply) {
        setFocusRequest({ kind: 'comment', commentId, action: 'edit' });
      } else if (active.anchor !== null) {
        setFocusRequest({ kind: 'line', key: active.anchor.key });
      }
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
        scope: noteScope,
        body: active.body,
      },
      { id: nextReviewCommentId(), now: Date.now() },
    );
    if (!result.ok) {
      setComposer({ ...active, error: result.message });
      textareaRef.current?.focus();
      return;
    }
    if (!commitComments(result.comments)) return;
    setShowComments(true);
    parked.clear();
    setComposer(null);
    setFocusRequest({ kind: 'line', key: active.anchor.key });
  });

  const cancelDelete = () => {
    const id = confirmDeleteId;
    setConfirmDeleteId(null);
    if (id !== null) setFocusRequest({ kind: 'comment', commentId: id, action: 'delete' });
  };

  const confirmDeleteComment = (commentId: string) => writeComments(commitComments => {
    const before = allCommentsRef.current;
    const target = before.find((comment) => comment.id === commentId) ?? null;
    const next = removeReviewComment(before, commentId);
    const removedIds =
      next === before ? new Set<string>() : new Set(before.filter((c) => !next.includes(c)).map((c) => c.id));
    if (next !== before && !commitComments(next)) return;
    setConfirmDeleteId(null);
    if (composer !== null) {
      const editingRemoved =
        composer.mode === 'edit' &&
        composer.commentId !== null &&
        removedIds.has(composer.commentId);
      const replyRemoved =
        composer.mode === 'reply' &&
        ((composer.parentId !== null && removedIds.has(composer.parentId)) ||
          (composer.replyToId !== null && removedIds.has(composer.replyToId)));
      if (editingRemoved || replyRemoved) setComposer(null);
    }
    if (target !== null) {
      const rootId = reviewThreadRootId(target);
      if (isReviewReply(target) && !removedIds.has(rootId)) {
        // Deleting a reply keeps its thread: land focus on the root's Reply
        // action so the thread stays keyboard-reachable.
        setFocusRequest({ kind: 'comment', commentId: rootId, action: 'reply' });
      } else {
        const resolved = resolvedComments.find((item) => item.comment.id === commentId);
        if (resolved?.anchor != null) {
          setFocusRequest({ kind: 'line', key: resolved.anchor.key });
        } else {
          diffRef.current?.focus({ preventScroll: true });
        }
      }
    }
  });

  const sendCommentToChat = (comment: ReviewComment, root: ReviewComment | null = null) => {
    // T97: a reply's quote carries the root excerpt + `Reply:` body; a root's
    // quote is the unchanged T77 `Comment:` draft.
    const draft = isReviewReply(comment)
      ? reviewCommentQuoteDraft(comment, root)
      : reviewCommentQuoteDraft(comment);
    if (draft === null) return;
    if (canOpenFile && review && selected && !selected.binary && !selected.truncated &&
        validTabPath(selected.path) && (selected.old_path == null || validTabPath(selected.old_path)) &&
        comment.path === selected.path && comment.oldPath === (selected.old_path ?? null) &&
        resolvedComments.some(item => item.comment === comment && item.status === 'current' &&
          item.anchor && !item.anchor.snippetOnly)) {
      const target: ReviewCommentTarget = {
        scope: quoteScope, source, base: view.base, whitespace: whitespaceActive, branch: review.current_branch ?? null,
        snapshot: review.baseline?.snapshot_id ?? null, snapshotTime: review.baseline?.created_at ?? null,
        comparison: review.base ?? null, path: selected.path, oldPath: selected.old_path ?? null,
        status: selected.status, comment: { ...comment }, root: root && { ...root },
      };
      if (reviewTargetFile(target, review, sessionId) === selected) locateReviewQuote(draft, target);
    }
    bindReviewQuote(draft, owner, comment, root,
      reviewWatchUnavailable || watched.changed(comment.path, comment.oldPath));
    onQuote(draft);
  };

  const toggleComments = () => {
    const next = !showComments;
    setShowComments(next);
    if (!next) {
      dismissDraft();
      setConfirmDeleteId(null);
    }
  };

  // --- T97: resolve / reopen / show resolved / expand resolved threads -------
  const resolveThread = (rootId: string, nextResolved: boolean) => {
    if (composerThreadRoot(composer) !== rootId || !keepDraft()) saveResolution(rootId, nextResolved);
  };

  const saveResolution = (rootId: string, nextResolved: boolean) => writeComments(commitComments => {
    const result = setCommentResolved(allCommentsRef.current, rootId, nextResolved, Date.now());
    if (!result.ok) return;
    if (result.changed && !commitComments(result.comments)) return;
    setConfirmDeleteId(null);
    if (composer !== null && composerThreadRoot(composer) === rootId) setComposer(null);
    setExpandedResolved((previous) => {
      if (!previous.has(rootId)) return previous;
      const next = new Set(previous);
      next.delete(rootId);
      return next;
    });
    // Resolving collapses the thread → focus `Reopen` in the compact bar;
    // reopening expands it → focus `Resolve` in the root card.
    setFocusRequest({
      kind: 'thread',
      rootId,
      action: nextResolved ? 'reopen' : 'resolve',
    });
  });

  const expandResolvedThread = (rootId: string) => {
    setShowComments(true);
    setConfirmDeleteId(null);
    setExpandedResolved((previous) => {
      if (previous.has(rootId)) return previous;
      const next = new Set(previous);
      next.add(rootId);
      return next;
    });
    setFocusRequest({ kind: 'thread', rootId, action: 'hide-thread' });
  };

  const collapseResolvedThread = (rootId: string) => {
    setConfirmDeleteId(null);
    if (composer !== null && composerThreadRoot(composer) === rootId) dismissDraft();
    setExpandedResolved((previous) => {
      if (!previous.has(rootId)) return previous;
      const next = new Set(previous);
      next.delete(rootId);
      return next;
    });
    setFocusRequest({ kind: 'thread', rootId, action: 'show-thread' });
  };

  const toggleShowResolved = () => {
    const next = !showResolved;
    setShowResolved(next);
    if (next) return;
    // Hiding resolved threads also hides any composer/confirm attached to one;
    // an unsaved new-root composer stays (its own line slot remains active).
    setConfirmDeleteId(null);
    // Re-showing starts from the compact bars again (no stale expansions).
    setExpandedResolved(new Set<string>());
    if (composer !== null && composer.mode !== 'new') {
      const rootId = composerThreadRoot(composer);
      if (rootId !== null && resolvedThreadIds.has(rootId)) dismissDraft();
    }
  };

  const onComposerKeyDown = (event: React.KeyboardEvent<HTMLTextAreaElement>) => {
    if (event.nativeEvent.isComposing || event.keyCode === 229 || event.getModifierState('AltGraph')) return;
    if (
      event.key === 'Escape' &&
      !event.metaKey &&
      !event.ctrlKey &&
      !event.altKey &&
      !event.shiftKey
    ) {
      event.preventDefault();
      event.stopPropagation();
      if (!event.repeat) {
        if (recovery?.confirming) recovery.setConfirming(false);
        else cancelComposer();
      }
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
      if (!event.repeat) saveComposer();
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
    if (!open || byFolder) return;
    const list = listRef.current;
    if (!inList) {
      if (list) list.scrollTop = 0;
      return;
    }
    const node = list?.querySelector<HTMLElement>(`[data-review-index="${activeIndex}"]`);
    if (!list || !node) return;
    const listRect = list.getBoundingClientRect();
    const rowRect = node.getBoundingClientRect();
    // Rects include interface zoom, but scrollTop uses unscaled pixels.
    const scale = findScale(list, listRect);
    // Fractional zoom can round a requested offset back past the edge.
    const rounding = scale === 1 ? 0 : 1;
    if (rowRect.top < listRect.top) {
      list.scrollTop += Math.floor((rowRect.top - listRect.top) / scale) - rounding;
    } else if (rowRect.bottom > listRect.bottom) {
      list.scrollTop += Math.ceil((rowRect.bottom - listRect.bottom) / scale) + rounding;
    }
  }, [open, activeIndex, paths.files, inList, byFolder]);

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
      if (reviewTextSelection(diffRef.current)) clearTranscriptSelection();
      setSelectionQuote(null);
    }
  };

  // Searching may select a different file. Never let it displace an
  // unsaved comment, a pending deletion, or an in-progress export.
  const find = useReviewFind(
    canOpenFile && !composer && !confirmDeleteId && !patchBusy && collapsibleFiles.length ? flat : null,
    layout.split,
    keymap,
    context.view,
  );
  const pageReady = !!page && loadedFor.current?.refreshKey === refreshKey &&
    loadedFor.current.reloadKey === reloadKey && !pinnedComment && !savingComment && !patchBusy &&
    !context.pending && !find.open && pathComposition === null;
  const pageActivation = useReviewActivation(useMemo(() => Symbol(), [pageRoute, review, pageReady, reloadKey]));
  function turnPage(direction: 'previous' | 'next', button: HTMLButtonElement) {
    if (!pageReady || !page || !review?.review_ticket || !isTauri() || pendingPage.current ||
        patchBusyRef.current || composingPath.current || !button.isConnected || !pager.current?.contains(button) ||
        button.closest('[hidden], [inert]') || getContextMenuRequest() ||
        document.querySelector('[aria-modal="true"], dialog[open]') ||
        (direction === 'previous' ? page.number <= 1 : !page.has_more)) return;
    const target = { route: pageRoute, key: reloadKey + 1, direction,
      number: page.number + (direction === 'next' ? 1 : -1) };
    // Keep focus in Review while the old controls unmount. If the user
    // leaves during the read, the result must not take it back.
    if (document.activeElement === button) panelRef.current?.focus({ preventScroll: true });
    pendingPage.current = target;
    setStep(target);
    setPhase('loading');
    setReloadKey(target.key);
  }

  // A watched edit, another approval or even a previously hidden comparison
  // invalidates this shortcut. File/context/export actions keep their own
  // native checks; this predicate only moves within an already visible patch.
  function currentToolPatch(request: ToolChangeRequest) {
    return markScope && native && isTauri() && review?.source === 'session' &&
      review.session_id === sessionId && review.ignore_whitespace === false &&
      validNativeTicket(review.review_ticket) && !reviewWatchUnavailable && !watched.dirty &&
      payload?.display === toolDisplay && commentProject?.current() &&
      !pathQuery && !composingPath.current && !find.open && !context.pending && !context.view &&
      !pinnedComment && !patchBusyRef.current && !savingComment && !revealComment && !revealing &&
      !selectionQuote && !hasCodeSelection(diffRef.current) && toolJump?.current(request);
  }
  // Moving away and back must not rearm the original opener. A different
  // successful jump can establish a new one under the current receipt.
  const retiredJump = useRef(new WeakSet<ToolChangeRequest>());
  useLayoutEffect(() => {
    if (!toolJump || !change || !destination?.key || destination.request !== change ||
        retiredJump.current.has(change)) return;
    if (!changeKey || selectedCollapsed || !inList || pathQuery || find.open || pinnedComment ||
        expanded || context.pending || context.view || patchBusy || !markScope) {
      retiredJump.current.add(change);
      return;
    }
    const showing = () => {
      if (!currentToolPatch(change)) return null;
      const pane = diffRef.current;
      const row = pane?.querySelector<HTMLElement>('[data-review-change]');
      if (!pane || !row?.isConnected || row.dataset.reviewAnchor !== changeKey ||
          row.closest('[inert],[hidden],[aria-hidden="true"]')) return null;
      const bounds = row.getBoundingClientRect();
      for (const region of [pane, panelRef.current]) {
        const area = region?.getBoundingClientRect();
        if (!area || !bounds.width || !bounds.height || bounds.bottom <= area.top || bounds.top >= area.bottom ||
            bounds.left >= area.right || bounds.right <= area.left) return null;
      }
      return change;
    };
    toolJump.showing.current = showing;
    return () => { if (toolJump.showing.current === showing) toolJump.showing.current = null; };
  });
  const match = find.position;
  useLayoutEffect(() => {
    if (!match) return;
    const path = match.row.file.path;
    setSelectedPath(path);
    setFileCollapsed(path, false);
  }, [match]);
  const marks = match && match.row.file === selected ? match.marks : undefined;
  // Find can temporarily point into a different hunk. Keep the original
  // choice for dismissal, clipped matches and old-side results.
  const locate = useMemo(() => openHere && selected && find.open && !context.view
    ? reviewFindTargets(selected, workspace) : null, [openHere, selected, workspace, find.open, context.view]);
  const [visibleFind, setVisibleFind] = useState<symbol | null>(null);
  const found = useMemo(() => locate && match && visibleFind === find.jumpOwner ? locate(match) : null,
    [locate, match, visibleFind, find.jumpOwner]);
  const currentMatch = found && selected && marks && readySelection && !context.pending && !incomplete && !find.partial &&
    !selectionQuote && !whitespaceActive && !reviewWatchUnavailable && flat.length === review?.totals.files &&
    indices.size === flat.length && !watched.changed(selected.path, selected.old_path ?? null)
    ? found : null;
  useLayoutEffect(() => {
    if (!currentMatch || !selected) return;
    findChanged.current = () => {
      if (watched.changed(selected.path, selected.old_path ?? null)) setVisibleFind(null);
    };
    return () => { findChanged.current = null; };
  }, [watched, selected, currentMatch]);
  const fileTarget = currentMatch ?? fallback;
  const openActivation = useReviewActivation(useMemo(() => Symbol(), [
    fileRevision, currentHunk, find.jumpOwner, !!currentMatch,
  ]));
  const overviewRevision = useMemo(() => Symbol(), [view, review, selected, displayDiff,
    layout.preferred, layout.split, layout.wrapped, marks, visibleThreads, showComments, expandedResolved]);
  const lastDisplay = useRef({ wrapped: layout.wrapped, split: layout.split });
  useLayoutEffect(() => {
    const pane = layout.pane.current;
    const previous = lastDisplay.current;
    const reflow = layout.wrapped !== previous.wrapped || layout.split !== previous.split;
    lastDisplay.current = { wrapped: layout.wrapped, split: layout.split };
    const display = layout.findViewport.current;
    if (!reflow) display.visible = undefined;
    if (!pane || (open && selectedCollapsed) || (!reflow && (!open || !marks))) return;
    // The selection owns a display change unless the user scrolled away.
    // Keep watching Find too, so clearing the range needs no fresh search.
    const selection = reflow ? reviewSelectionAnchor(pane, layout.wrapped) : undefined;
    if (selection) {
      if (layout.selectionViewport.current.visible !== false) {
        positionReviewHit(pane, selection.hit, selection.bounds);
      }
      if (!open || !marks) return;
      display.visible = false;
    }
    const editor = open ? textareaRef.current : null;
    let hit = !open || marks ? pane.querySelector<HTMLElement>(open
      ? '[data-review-anchor] [data-review-current]' : '[data-review-current]') : null;
    if (!hit && editor === document.activeElement && pane.contains(editor)) hit = editor;
    if (!hit) return;
    const row = hit.closest<HTMLElement>('[data-review-anchor]');
    const destination = openHere && open && marks && match?.row.side === 'new' && row?.dataset.reviewAnchorSide === 'new' &&
      row.dataset.reviewAnchorLine === String(match.row.line);
    return positionReviewHit(pane, hit, undefined, open && marks ? display : undefined,
      destination ? visible => setVisibleFind(visible ? find.jumpOwner : null) : undefined);
  }, [open, marks, selectedCollapsed, layout.wrapped, layout.split, layout.pane, layout.findViewport,
    layout.selectionViewport, openHere, match, find.jumpOwner]);
  const chooseFile = (path: string) => {
    if (pinnedComment) return;
    find.dismiss();
    // The diff pane is shared by all files. Reset only for an explicit
    // change here. Find, comment and timeline jumps position their own hit.
    const pane = diffRef.current;
    if (pane && path !== selectedPath) {
      pane.scrollTop = 0;
      pane.scrollLeft = 0;
    }
    if (fileMemory && canOpenFile && review && !fileRequest) rememberReviewFile(fileMemory, view, review, path);
    setSelectedPath(path);
    // Pointer selection can leave focus on a row button. Hand it back to
    // the list so Enter and Shift+Enter follow its active descendant.
    const list = listRef.current;
    const focused = list?.ownerDocument.activeElement;
    if (!byFolder && focused?.matches('button[data-review-index]') && list?.contains(focused)) {
      list.focus({ preventScroll: true });
    }
  };

  // A staged comment has its own destination, independent of file memory.
  // Preflight before changing the selection or opening a concealed dock.
  useEffect(() => {
    if (preparedComment.current?.request !== revealComment) preparedComment.current = null;
    if (!revealComment) return;
    const request = revealComment;
    const target = request.target;
    if (!request.valid()) return request.finish();
    if (scoped) return request.finish('Return to the original Review source first.');
    if (pinnedComment || savingComment || patchBusyRef.current || context.pending || find.open ||
        composingPath.current || hasCodeSelection(diffRef.current)) {
      return request.finish('Finish the current Review action first.');
    }
    if (target.scope !== quoteScope || native !== isTauri() ||
        !savedReviewTarget(target, allCommentsRef.current)) return request.finish(unavailableComment);

    let cancelled = false;
    const sequence = requestRef.current;
    let observed: ReturnType<typeof followReviewRead> | undefined;
    const sinceOpen = open ? watched : watchReviewFiles(workspace);
    const apply = (result: SessionReview) => {
      if (cancelled) return;
      if (!request.valid() || sequence !== requestRef.current) return request.finish();
      observed?.(result);
      const file = reviewTargetFile(target, result, sessionId);
      if (!file || sinceOpen.changed(target.path, target.oldPath) ||
          !savedReviewTarget(target, allCommentsRef.current)) return request.finish(unavailableComment);
      const anchors = open && file === selected ? selectedAnchors :
        buildReviewAnchors(file.path, file.old_path ?? null, file.diff);
      if (!currentReviewThread(target, sessionId, anchors)) return request.finish(unavailableComment);
      if (open) {
        setSelectedPath(file.path);
        setRevealing(request);
      } else {
        preparedComment.current = { request, result };
        setSource(target.source);
        setBase(target.base);
        setIgnoreWhitespace(target.whitespace);
      }
      request.open();
    };
    if (open) {
      if (!review || !canOpenFile || source !== target.source || view.base !== target.base ||
          whitespaceActive !== target.whitespace || loadedFor.current?.refreshKey !== refreshKey ||
          loadedFor.current.reloadKey !== reloadKey) return request.finish('Return to the original Review source first.');
      apply(review);
    } else {
      if (fileRequest) return request.finish(unavailableComment);
      if (reviewWatch) reviewWatch.current = sinceOpen;
      observed = followReviewRead(owner, onReviewRead, target);
      const load = native
        ? reviewChanges(target.source, target.base, sessionId, target.whitespace, undefined, workspace)
        : reviewChanges(target.source, target.base, sessionId, target.whitespace);
      void load.then(apply).catch(() => {
        if (!cancelled) request.finish(unavailableComment);
      });
    }
    return () => {
      cancelled = true;
      observed?.();
      if (!open && reviewWatch?.current === sinceOpen) reviewWatch.current = null;
    };
  }, [revealComment]);

  // A file transition resets thread expansion. Reveal only after that
  // reset, then focus the exact card once the correct side is mounted.
  useEffect(() => {
    if (!revealing) return;
    setRevealing(null);
    const target = revealing.target;
    if (revealing !== revealComment || !revealing.valid() || !open || !canOpenFile || target.scope !== quoteScope ||
        pinnedComment || patchBusy || savingComment || selected?.path !== target.path) {
      return revealing.finish(unavailableComment);
    }
    setFileCollapsed(target.path, false);
    setShowComments(true);
    setShowResolved(true);
    setExpandedResolved(previous => new Set(previous).add((target.root ?? target.comment).id));
    setFocusRequest({ kind: 'staged', request: revealing });
  }, [revealing]);

  const toggleSelectedCollapsed = () => {
    if (selected === null || !selectedCollapsible) return;
    if (!selectedCollapsed && !canReplaceEditor()) return;
    setFileCollapsed(selected.path, !selectedCollapsed);
  };

  const toggleAllCollapsed = () => {
    if (collapsibleFiles.length === 0) return;
    if (allCollapsed) {
      setCollapsedPaths(new Set<string>());
      return;
    }
    if (!canReplaceEditor()) return;
    setCollapsedPaths(new Set(collapsibleFiles.map((file) => file.path)));
    clearTranscriptSelection();
    setSelectionQuote(null);
  };

  // --- T92: copy / export patch --------------------------------------------
  const copyBackup = (button: HTMLButtonElement, read: () => string | null) => {
    const value = read();
    if (!value) {
      emitToast('error', 'Could not copy the comment backup. Try again.');
      return;
    }
    void copyReview(button, value, () => value === read(), copied => {
      if (copied) emitToast('success', 'Comment backup copied as JSON');
      else emitToast('error', 'Could not copy the comment backup. Try again.');
    });
  };

  const copyPatchText = (button: HTMLButtonElement, build: ReturnType<typeof buildReviewPatch>, partial = false) => {
    if (!canOpenFile || native !== isTauri()) return;
    if (build.text.length === 0) {
      emitToast('info', 'No patch content to copy.');
      return;
    }
    const sequence = requestRef.current;
    const current = () => native === isTauri() && sequence === requestRef.current &&
      loadedFor.current?.view === view && loadedFor.current?.refreshKey === refreshKey &&
      loadedFor.current?.reloadKey === reloadKey;
    void copyReview(button, build.text, current, copied => {
      if (copied) emitToast('success', reviewPatchCopiedToast(build, partial));
      else emitToast('error', 'Couldn’t copy the patch.');
    });
  };

  /**
   * Export the whole review (`target: 'all'`) or the selected file
   * (`target: 'file'`). The native save dialog picks the `.patch` destination;
   * the host re-reads the review source, assembles the patch and writes it
   * atomically. Cancelling the dialog is silent; failures toast cleanly.
   */
  const handleExportPatch = async (target: 'all' | 'file') => {
    const owner = exportOwner.current;
    if (!owner || native !== isTauri() || !exportReady || patchBusyRef.current || review === null) return;
    const sequence = requestRef.current;
    const current = () => native === isTauri() && exportOwner.current === owner && requestRef.current === sequence;
    if (target === 'all' && files.length === 0) return;
    if (target === 'file' && selected === null) return;
    const build = target === 'all' ? patchBuild : filePatchBuild;
    if (build === null || build.text.length === 0) {
      emitToast('info', 'There’s no patch content to export.');
      return;
    }
    const filePath = target === 'file' && selected !== null ? selected.path : null;
    let ticket: string | null = null;
    patchBusyRef.current = true;
    setPatchBusy(true);
    try {
      if (native) {
        ticket = await prepareReviewExport(review.review_ticket,
          filePath === null ? { kind: 'all' } : { kind: 'file', path: filePath });
        if (!current()) return;
      }
      const chosen = await pickReviewPatchPath(
        defaultReviewPatchPath(workspacePath ?? '', source, filePath, page?.number),
      );
      if (chosen === null || !current()) return;
      let saved;
      if (native) {
        if (!ticket) return;
        const approval = ticket;
        ticket = null;
        saved = await exportReviewedPatch(approval, chosen);
      } else {
        saved = await exportReviewPatch(chosen, {
          source,
          base: view.base,
          sessionId,
          file: filePath,
          ...(whitespaceActive ? { ignoreWhitespace: true } : {}),
        });
      }
      if (saved && current()) {
        emitToast('success', reviewPatchSavedToast(saved.path, saved, target === 'all' && partialPatch));
      }
    } catch (reason: unknown) {
      if (current()) emitToast('error', `Could not export the patch: ${describeReviewError(reason)}`);
    } finally {
      if (ticket) void exportReviewedPatch(ticket, null).catch(() => undefined);
      patchBusyRef.current = false;
      setPatchBusy(false);
    }
  };

  const paneKeysEnabled = canOpenFile && !readingKeys && !find.open && !composer && !confirmDeleteId && !patchBusy;
  const lineKeys = lineReady && canOpenFile && !readingKeys && !find.open && !confirmDeleteId;
  const canBrowse = canOpenFile && !pinnedComment && !patchBusy && pathComposition === null &&
    paths.files.length > 0 && indices.size === flat.length;
  const canStep = canBrowse && (paths.files.length > 1 || !inList);
  const cycleDiffFiles = paneKeysEnabled && activeIndex >= 0 && canStep;
  const stepFile = (forward: boolean) => {
    const next = forward ? paths.next : paths.previous;
    if (!canStep || !next || next.path === selectedPath) return;
    chooseFile(next.path);
  };
  function clearPathFilter() {
    composingPath.current = false;
    setPathQuery('');
    setPathComposition(null);
    pathInput.current?.focus({ preventScroll: true });
  }
  function pathKey(event: React.KeyboardEvent<HTMLInputElement>) {
    const { key, currentTarget: input, nativeEvent } = event;
    if (event.defaultPrevented || composingPath.current || pathComposition !== null || nativeEvent.isComposing ||
        event.keyCode === 229 || event.getModifierState('AltGraph')) {
      event.stopPropagation();
      return;
    }
    if (event.ctrlKey || event.metaKey || event.shiftKey || event.altKey ||
        nativeEvent.getModifierState('OS') || nativeEvent.getModifierState('Super') ||
        nativeEvent.getModifierState('Hyper') || document.activeElement !== input ||
        input.closest('[hidden], [inert]') || getContextMenuRequest() ||
        document.querySelector('[aria-modal="true"], dialog[open]')) return;
    const arrow = key === 'ArrowDown' || key === 'ArrowUp';
    if (!arrow && key !== 'Enter' && key !== 'Escape') return;
    if (arrow && (readingKeys || (keymap && resolveKeymapAction(event, keymap)))) return;
    event.stopPropagation();
    event.preventDefault();
    if (event.repeat) return;
    if (key === 'Escape') {
      if (pathQuery) clearPathFilter();
      else listRef.current?.focus({ preventScroll: true });
      return;
    }
    if (!canBrowse) return;
    if (!inList) stepFile(key !== 'ArrowUp');
    const target = arrow ? listRef.current : diffRef.current;
    target?.focus({ preventScroll: true });
  }

  const onPanelKeyDown = (event: React.KeyboardEvent<HTMLElement>) => {
    if (find.handleKey(event)) return;
    if (event.defaultPrevented || event.nativeEvent.isComposing || event.keyCode === 229 ||
        event.getModifierState?.('AltGraph')) return;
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
      if (getContextMenuRequest() || document.querySelector('[aria-modal="true"], dialog[open]')) return;
      event.preventDefault();
      event.stopPropagation();
      // T77: Esc backs out of the innermost comment UI first (composer, then
      // delete confirmation), so it can never close the panel and lose a draft.
      if (event.repeat) return;
      const details = errorDetails.current;
      if (details?.open && target && details.contains(target)) {
        details.open = false;
        details.querySelector('summary')?.focus();
        return;
      }
      if (recovery?.confirming) {
        recovery.setConfirming(false);
        recoveryToggle.current?.focus();
        return;
      }
      if (composer !== null) {
        cancelComposer();
        return;
      }
      if (confirmDeleteId !== null) {
        cancelDelete();
        return;
      }
      const pane = diffRef.current;
      // Select all from the keyboard menu returns focus to the same
      // line control. Escape should still clear that range first.
      if (pane && target && pane.contains(target) && pane.ownerDocument.activeElement === target &&
          !target.closest('[data-review-comment-ui]') && reviewTextSelection(pane)) {
        clearTranscriptSelection();
        setSelectionQuote(null);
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
    // A failed refresh can leave an earlier file list in memory. Native
    // disclosure and text navigation must not select a hidden diff row.
    if (target?.closest('.review-state-error, .review-pages')) return;
    // T77: arrow/Home/End/Enter inside the comment thread/composer are ordinary
    // control navigation, never changed-file selection.
    if (target?.closest('[data-review-comment-button], [data-review-comment-ui], [data-review-overview], [data-review-folders], [data-review-hunks]')) return;
    if (stepReviewHunk(event, diffRef.current, keymap, hunkStep.current)) return;
    if (event.metaKey || event.ctrlKey || event.altKey || event.shiftKey) return;
    if (!paths.files.length || pinnedComment || target?.closest('.review-path-tools')) return;
    if (target === diffRef.current && !paneKeysEnabled) return;
    if (target && diffRef.current?.contains(target) && reviewTextSelection(diffRef.current)) return;
    if (lineKeys && target && target === diffRef.current && enterReviewLines(event, target, keymap)) return;
    if (cycleDiffFiles && stepReviewFile(event, diffRef.current, keymap, stepFile)) return;
    if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      if (!canBrowse) return;
      event.preventDefault();
      stepFile(event.key === 'ArrowDown');
      return;
    }
    if (event.key === 'Home' || event.key === 'End') {
      if (!canBrowse) return;
      event.preventDefault();
      const edge = paths.files[event.key === 'Home' ? 0 : paths.files.length - 1];
      if (edge) chooseFile(edge.path);
      return;
    }
    if (event.key === 'Enter') {
      // Native activation on a focused row / header button is left alone.
      if (target && target.closest('button, a')) return;
      if (canBrowse && !inList && target === listRef.current) stepFile(true);
      if (selected !== null || (canBrowse && target === listRef.current)) {
        event.preventDefault();
        diffRef.current?.focus({ preventScroll: true });
      }
    }
  };

  const summaryVisible = phase === 'ready' && review !== null && review.files.length > 0;
  const loading = phase === 'loading';
  // Hold the same disabled controls during a step. The summary and other
  // toolbar rows below them may grow or shrink with the returned files.
  const shownPage = page ?? (loading && pageRead ? review?.page : undefined);
  const exportHint = fileRequest ? 'Show all uncommitted changes before exporting a patch' : undefined;
  // T68 source metadata comes from the latest response; an old response (or a
  // pre-T68 mock without `is_git`) leaves every source selectable.
  const availability = reviewSourceAvailability(result);
  const baseOptions = reviewBaseOptions(result, base).filter(option => !historical || reviewRef(option));
  const baseValue = selectedReviewBase(result, base);
  const missingChange = destination && destination.request === change && !destination.key
    ? 'Couldn’t identify this change in the current session diff.' : null;
  const emptyMessage = missingChange ?? (page ? 'No changes to show on this page.' :
    reviewEmptyMessage(source, review?.base ?? baseValue, whitespaceActive));
  const sourceDisabled = (option: ReviewSource): boolean => {
    if (turnOpen && sameTurnOwner) return turnScope.blocked.includes(option);
    if (option === 'uncommitted') return !availability.uncommitted;
    if (reviewUsesBase(option)) return !availability.branch;
    return false;
  };
  const sourceTitle = (option: ReviewSource): string => {
    if (sourceDisabled(option)) {
      return reviewUsesBase(option) ? 'No base branch available.' : 'Not a git repository.';
    }
    return REVIEW_SOURCE_TITLES[option];
  };

  // --- T77/T97 comment UI renderers -----------------------------------------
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
    const replyMode = active.mode === 'reply';
    const editingReply = active.mode === 'edit' && active.parentId !== null;
    const replyingToRoot =
      replyMode && active.replyToId !== null && active.replyToId === active.parentId;
    const inputLabel = replyMode
      ? replyingToRoot
        ? `Reply to comment on ${active.detailLabel}`
        : `Reply to reply on ${active.detailLabel}`
      : active.mode === 'edit'
        ? editingReply
          ? `Edit reply on ${active.detailLabel}`
          : `Edit comment on ${active.detailLabel}`
        : `Comment on ${active.detailLabel}`;
    const composerTitle = replyMode
      ? 'Add reply'
      : active.mode === 'edit'
        ? editingReply
          ? 'Edit reply'
          : 'Edit comment'
        : 'Add comment';
    const placeholder = replyMode
      ? 'Write a reply…'
      : active.mode === 'edit'
        ? editingReply
          ? 'Edit your reply…'
          : 'Edit your comment…'
        : 'Write a comment about this line…';
    return (
      <div
        className={`review-comment-composer${overLimit ? ' is-over-limit' : ''}`}
        data-review-composer={active.targetKey}
        data-review-composer-mode={active.mode}
        data-review-composer-parent={active.parentId ?? undefined}
        data-review-composer-reply-to={active.replyToId ?? undefined}
        data-review-comment-ui
        role="group"
        aria-label={inputLabel}
      >
        <div className="review-comment-composer-head">
          <span className="review-comment-composer-title">{composerTitle}</span>
          <span className="review-comment-composer-loc mono" title={active.detailLabel} aria-live="polite">
            {active.detailLabel}
          </span>
        </div>
        <CommentField
          project={!historical && open && !savingComment && draftScope && commentProject?.workspace === workspace && commentProject
            ? { ...commentProject, owner: commentOwner } : undefined}
          commentKey={active.targetKey} limit={MAX_REVIEW_COMMENT_BODY}
          ref={textareaRef}
          className="review-comment-input"
          data-review-comment-input
          data-review-comment-dirty={discarded.dirty || savingComment || undefined}
          value={active.body}
          aria-label={inputLabel}
          aria-invalid={error.length > 0}
          aria-describedby={error.length > 0 ? errorId : undefined}
          placeholder={placeholder}
          rows={3}
          spellCheck
          onChange={event => updateDraft({ ...active, body: event.target.value, error: '', rangeHint: undefined })}
          onSelect={event => parked.rememberCaret(event.currentTarget)}
          onBlur={event => parked.rememberCaret(event.currentTarget)}
          onScroll={event => parked.rememberCaret(event.currentTarget)}
          onKeyDown={onComposerKeyDown}
        />
        {active.rangeHint && <span className="review-comment-range-hint" role="status">{active.rangeHint}</span>}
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
              {active.mode === 'new' && !selected?.truncated && ' · Shift-click a line button to extend'}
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
              aria-busy={savingComment || undefined}
              title={
                replyMode
                  ? 'Save reply (⌘/Ctrl+Enter)'
                  : 'Save comment (⌘/Ctrl+Enter)'
              }
              onClick={saveComposer}
            >
              {savingComment ? 'Saving…' : replyMode ? 'Reply' : 'Save'}
            </button>
          </div>
        </div>
      </div>
    );
  };

  const renderCommentCard = (thread: ReviewThread, resolved: ResolvedReviewComment) => {
    const comment = resolved.comment;
    const root = thread.root.comment;
    const loc = reviewCommentLineLabel(comment);
    const reply = resolved.isReply;
    const editing =
      composer !== null && composer.mode === 'edit' && composer.commentId === comment.id;
    const confirming = confirmDeleteId === comment.id;
    const replyCount = thread.replyCount;
    const confirmText = reply
      ? 'Delete this reply?'
      : replyCount > 0
        ? `Delete this thread and its ${replyCount} ${replyCount === 1 ? 'reply' : 'replies'}?`
        : 'Delete this comment?';
    const confirmLabel = reply
      ? 'Delete reply'
      : replyCount > 0
        ? 'Delete thread'
        : 'Delete comment';
    return (
      <article
        key={comment.id}
        tabIndex={-1}
        className={`review-comment ${reply ? 'review-comment-reply' : 'review-comment-root'}${
          resolved.status !== 'current' ? ' is-outdated' : ''
        }${editing ? ' is-editing' : ''}`}
        data-review-comment-id={comment.id}
        data-review-comment-status={resolved.status}
        data-review-comment-kind={reply ? 'reply' : 'root'}
        data-review-comment-parent={reply && comment.parentId != null ? comment.parentId : undefined}
        data-review-comment-ui
        aria-label={
          reply
            ? `Reply by ${comment.author} on ${loc}`
            : `Comment by ${comment.author} on ${loc}`
        }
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
          {!reply && thread.resolved && (
            <span
              className="review-comment-resolved-badge"
              data-review-comment-resolved-badge
              title="This thread is resolved."
            >
              <Check size={10} strokeWidth={2.2} aria-hidden="true" />
              <span>Resolved</span>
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
        {!confirming && !editing && (
          <div className="review-comment-actions">
            {!reply &&
              (thread.resolved ? (
                <button
                  type="button"
                  className="review-comment-action review-comment-action-resolve"
                  data-review-comment-action="reopen"
                  aria-label={`Reopen thread on ${loc}`}
                  title="Reopen this thread"
                  onClick={() => resolveThread(root.id, false)}
                >
                  <RotateCcw size={11} strokeWidth={1.9} aria-hidden="true" />
                  Reopen
                </button>
              ) : (
                <button
                  type="button"
                  className="review-comment-action review-comment-action-resolve"
                  data-review-comment-action="resolve"
                  aria-label={`Resolve thread on ${loc}`}
                  title="Resolve this thread"
                  onClick={() => resolveThread(root.id, true)}
                >
                  <Check size={11} strokeWidth={2.1} aria-hidden="true" />
                  Resolve
                </button>
              ))}
            <button
              type="button"
              className="review-comment-action review-comment-action-reply"
              data-review-comment-action="reply"
              aria-label={
                reply ? `Reply to reply on ${loc}` : `Reply to comment on ${loc}`
              }
              title={reply ? 'Reply in this thread' : 'Reply to this comment'}
              onClick={() => startReplyComment(comment, root)}
            >
              <ReplyIcon size={11} strokeWidth={1.9} aria-hidden="true" />
              Reply
            </button>
            <button
              type="button"
              className="review-comment-action review-comment-action-quote"
              data-review-comment-action="quote"
              aria-label={
                reply
                  ? `Send reply on ${loc} to chat`
                  : `Send comment on ${loc} to chat`
              }
              title="Add this comment to the chat composer as a quote"
              onClick={() => sendCommentToChat(comment, reply ? root : null)}
            >
              <QuoteIcon size={11} strokeWidth={1.9} aria-hidden="true" />
              Send to chat
            </button>
            <button
              type="button"
              className="review-comment-action"
              data-review-comment-action="edit"
              aria-label={reply ? `Edit reply on ${loc}` : `Edit comment on ${loc}`}
              onClick={() => startEditComment(comment, resolved.anchor)}
            >
              Edit
            </button>
            <button
              type="button"
              className="review-comment-action review-comment-action-danger"
              data-review-comment-action="delete"
              aria-label={reply ? `Delete reply on ${loc}` : `Delete comment on ${loc}`}
              onClick={() => { if (canReplaceEditor()) setConfirmDeleteId(comment.id); }}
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
            aria-label={
              reply
                ? 'Confirm delete reply'
                : replyCount > 0
                  ? 'Confirm delete thread'
                  : 'Confirm delete comment'
            }
            onKeyDown={onConfirmKeyDown}
          >
            <span className="review-comment-confirm-text">{confirmText}</span>
            <button
              type="button"
              className="button button-danger review-comment-confirm-delete"
              data-review-comment-action="confirm-delete"
              aria-label={
                reply
                  ? `Delete reply on ${loc} permanently`
                  : replyCount > 0
                    ? `Delete thread on ${loc} permanently`
                    : `Delete comment on ${loc} permanently`
              }
              onClick={() => confirmDeleteComment(comment.id)}
            >
              {confirmLabel}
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
        {editing && renderComposer()}
      </article>
    );
  };

  const renderThread = (thread: ReviewThread) => {
    const rootId = thread.root.comment.id;
    const rootComment = thread.root.comment;
    const loc = reviewCommentLineLabel(rootComment);
    const resolved = thread.resolved;
    // Resolved threads collapse to a compact summary bar by default; the user
    // can expand one (`Show thread`) to read the full thread + Reopen/Hide.
    // Unresolved threads are always expanded.
    const expanded = !resolved || expandedResolved.has(rootId);
    const replyCount = thread.replyCount;
    if (!expanded) {
      const snippet = reviewThreadSnippet(rootComment.body);
      return (
        <div
          key={rootId}
          className="review-thread review-thread-resolved is-collapsed"
          data-review-thread-id={rootId}
          data-review-thread-resolved="true"
          data-review-thread-collapsed="true"
          data-review-thread-comment-count={thread.commentCount}
          data-review-thread-reply-count={replyCount}
          data-review-comment-ui
        >
          <div
            className="review-thread-summary"
            role="group"
            aria-label={`Resolved thread on ${loc} by ${rootComment.author}`}
          >
            <span className="review-thread-resolved-badge">
              <Check size={11} strokeWidth={2.2} aria-hidden="true" />
              <span>Resolved</span>
            </span>
            <span className="review-thread-summary-author">{rootComment.author}</span>
            <span className="review-thread-summary-sep" aria-hidden="true">
              ·
            </span>
            <span className="review-thread-summary-snippet" title={snippet}>
              {snippet}
            </span>
            {replyCount > 0 && (
              <>
                <span className="review-thread-summary-sep" aria-hidden="true">
                  ·
                </span>
                <span
                  className="review-thread-summary-replies muted"
                  data-review-thread-reply-total={replyCount}
                >
                  {reviewReplyCountLabel(replyCount)}
                </span>
              </>
            )}
            <span className="review-thread-summary-actions">
              <button
                type="button"
                className="review-comment-action review-thread-show"
                data-review-comment-action="show-thread"
                aria-expanded="false"
                aria-label={`Show resolved thread on ${loc}`}
                title="Show the full resolved thread"
                onClick={() => expandResolvedThread(rootId)}
              >
                Show thread
              </button>
              <button
                type="button"
                className="review-comment-action"
                data-review-comment-action="reopen"
                aria-label={`Reopen thread on ${loc}`}
                title="Reopen this thread"
                onClick={() => resolveThread(rootId, false)}
              >
                <RotateCcw size={11} strokeWidth={1.9} aria-hidden="true" />
                Reopen
              </button>
            </span>
          </div>
        </div>
      );
    }
    const threadComposer =
      composer !== null && composer.mode === 'reply' && composer.parentId === rootId;
    return (
      <div
        key={rootId}
        className={`review-thread${resolved ? ' is-resolved' : ''}`}
        data-review-thread-id={rootId}
        data-review-thread-resolved={resolved ? 'true' : 'false'}
        data-review-thread-collapsed="false"
        data-review-thread-comment-count={thread.commentCount}
        data-review-thread-reply-count={replyCount}
        data-review-comment-ui
      >
        {resolved && (
          <div className="review-thread-resolved-strip">
            <span className="review-thread-resolved-badge">
              <Check size={11} strokeWidth={2.2} aria-hidden="true" />
              <span>Resolved</span>
            </span>
            <button
              type="button"
              className="review-comment-action"
              data-review-comment-action="hide-thread"
              aria-expanded="true"
              aria-label={`Hide resolved thread on ${loc}`}
              title="Collapse this resolved thread"
              onClick={() => collapseResolvedThread(rootId)}
            >
              Hide thread
            </button>
          </div>
        )}
        {renderCommentCard(thread, thread.root)}
        {thread.replies.length > 0 && (
          <div className="review-thread-replies" data-review-thread-replies>
            {thread.replies.map((reply) => renderCommentCard(thread, reply))}
          </div>
        )}
        {threadComposer && renderComposer()}
      </div>
    );
  };

  const renderCommentSlot = (
    anchor: ReviewAnchorLine,
    lineThreads: readonly ReviewThread[],
  ) => (
    <>
      {lineThreads.map((thread) => renderThread(thread))}
      {composer !== null &&
      composer.mode === 'new' &&
      composer.anchor !== null &&
      composer.targetKey === anchor.key
        ? renderComposer()
        : null}
    </>
  );

  function renderFileRow(file: ReviewFile, tree?: FolderFile) {
    const index = indices.get(file.path) ?? -1;
    const count = fileCommentCounts.get(file.path) ?? 0;
    const mention = prepareMention && mentionReady && file.status !== 'deleted';
    const active = file.path === selectedPath;
    return (
      <button
        key={tree ? 'file:' + file.path : file.path}
        id={`review-file-${index}`}
        type="button"
        role="option"
        aria-selected={active}
        aria-disabled={(pinnedComment && !active) || undefined}
        data-review-index={index}
        data-review-path={file.path}
        data-review-checked={reviewed?.has(index) || undefined}
        className={`review-row${active ? ' is-active' : ''}`}
        tabIndex={-1}
        title={file.old_path ? `${file.old_path} → ${file.path}` : file.path}
        onPointerDown={mention ? (event) => mentions.start(event, file.path) : undefined}
        onKeyDown={mention ? (event) => { mentions.key(event, file.path); } : undefined}
        onContextMenu={mention ? (event) => {
          const item = mentions.item(event.currentTarget, file.path);
          if (!item) return;
          event.preventDefault();
          event.stopPropagation();
          showContextMenu({
            x: event.clientX, y: event.clientY, anchor: listRef.current,
            label: 'Changed file actions', header: { title: file.path },
            sections: [{ id: 'prompt', items: [item] }],
          });
        } : undefined}
        onClick={() => chooseFile(file.path)}
        {...tree?.props}
        aria-label={tree ? [reviewStatusLabel(file.status), file.path, file.old_path && 'from ' + file.old_path,
          '+' + file.additions, '−' + file.deletions,
          count && reviewCommentCountLabel(count), reviewed?.has(index) && 'Reviewed'].filter(Boolean).join(', ') : undefined}
      >
        <span
          className={`review-mark review-mark-${file.status}`}
          aria-hidden="true"
        >
          {STATUS_MARK[file.status]}
        </span>
        <span className="review-row-path mono">
          {tree?.label ?? file.path}
          {(tree || paths.active) && file.old_path &&
            <span className="review-path-prior muted">from {file.old_path}</span>}
        </span>
        {count > 0 && (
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
          {reviewed?.has(index) && <Check size={13} role="img" aria-label="Reviewed" />}
          <span className="diff-stat-add">+{file.additions}</span>
          <span className="diff-stat-del">−{file.deletions}</span>
        </span>
      </button>
    );
  }

  const sourceTabs = (
    <div className="review-source-tabs" role="group" aria-label="Review source">
      {REVIEW_SOURCES.map((option) => {
        const disabled = sourceDisabled(option);
        const active = !turnOpen && source === option;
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
              if (disabled || active || keepDraft()) return;
              if (turnOpen) {
                returnToSource.current = option;
                sourceOwner.current = owner;
                setTurnScope(undefined);
              }
              consumedChange.current = change;
              setSource(option);
            }}
          >
            {REVIEW_SOURCE_LABELS[option]}
          </button>
        );
      })}
      {(canReadTurn || turnOpen) && (
        <button type="button" data-review-source="turn" aria-pressed={turnOpen && sameTurnOwner}
          className={`review-source-tab${turnOpen && sameTurnOwner ? ' is-active' : ''}`}
          disabled={!canReadTurn || pinnedComment || savingComment || patchBusy || context.pending || find.open}
          title="Review recorded file edits since the last prompt" onClick={() => {
            if ((turnOpen && sameTurnOwner) || !canReadTurn || !commentProject.current() || keepDraft() ||
                pinnedComment || savingComment || patchBusyRef.current || context.pending || find.open) return;
            consumedChange.current = change;
            requestRef.current++;
            loadedFor.current = null;
            setPayload(null);
            setPhase('idle');
            setSelectedPath(null);
            setTurnScope({ owner, change, reveal: revealComment, blocked: REVIEW_SOURCES.filter(sourceDisabled) });
          }}>Last turn</button>
      )}
    </div>
  );
  if (turnOpen) return (
    <ReviewTurn review={savedTurn} workspace={workspace} expanded={expanded} expand={changeExpanded} close={onClose}
      keymap={keymap} readingKeys={readingKeys} layout={layout}>
      {sourceTabs}
    </ReviewTurn>
  );
  if (scoped) return (
    <ReviewUntrackedFolder initial={scoped.initial} choices={scoped.choices}
      workspace={workspace} sessionId={sessionId} refreshKey={refreshKey} reviewWatch={reviewWatch}
      expanded={expanded} onExpandedChange={changeExpanded} keymap={keymap} readingKeys={readingKeys} layout={layout}
      back={() => {
        backFromFolder.current = true;
        setFolderScope(null);
      }} />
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
      data-review-show-resolved={showResolved ? 'true' : 'false'}
      data-review-whitespace-ignored={whitespaceActive ? 'true' : 'false'}
      data-review-whitespace-supported={whitespaceSupported ? 'true' : 'false'}
      data-review-inline-changes={inlineChanges ? 'true' : 'false'}
      onKeyDown={onPanelKeyDown}
    >
        {shownPage && (
          <div className="review-pages" ref={pager} role="group" aria-label="Changed file pages" aria-busy={loading}>
            <button {...pageActivation} type="button" className="icon-button" data-direction="previous"
              aria-label="Previous page" title="Previous page of changed files"
              disabled={!pageReady || shownPage.number <= 1}
              onClick={event => turnPage('previous', event.currentTarget)}>
              <ChevronLeft size={15} aria-hidden="true" />
            </button>
            <span className="tabular" role="status" aria-atomic="true">Page {shownPage.number}</span>
            <button {...pageActivation} type="button" className="icon-button" data-direction="next"
              aria-label="Next page" title="Next page of changed files"
              disabled={!pageReady || !shownPage.has_more}
              onClick={event => turnPage('next', event.currentTarget)}>
              <ChevronRight size={15} aria-hidden="true" />
            </button>
            <span id="review-truncation" className="muted">Filter, Find and patches use only this page.</span>
          </div>
        )}
        <div
          className="review-toolbar review-sources"
          data-review-sources
          data-review-source-current={source}
        >
          {fileRequest ? (
            <div className="review-file-scope" data-review-file-scope>
              <button type="button" className="review-source-tab" disabled={pinnedComment} onClick={onClose}>
                Back to Files
              </button>
              <span className="muted">Uncommitted · One file</span>
              <button type="button" className="review-source-tab" aria-label="Show all uncommitted changes"
                title="Open the complete uncommitted review"
                disabled={!onShowAll || pinnedComment || !review || loading} onClick={onShowAll}>
                Show all
              </button>
            </div>
          ) : <>
          {sourceTabs}
          {open && native && source === 'uncommitted' && workspace &&
            (phase === 'error' || (phase === 'ready' && review?.source === source && review.is_git)) && (
            <UntrackedChooser choices={phase === 'ready' ? folderChoices : []}
              disabled={pinnedComment || savingComment || patchBusy || context.pending || find.open}
              submit={folder => {
                if (!isTauri() || pinnedComment || savingComment || patchBusyRef.current ||
                    context.pending || find.open || keepDraft()) return;
                requestRef.current++;
                loadedFor.current = null;
                setPayload(null);
                setPhase('idle');
                setSelectedPath(null);
                setFolderScope({ owner, change, choices: phase === 'ready' ? folderChoices : [],
                  initial: { folder, revision: refreshKey } });
              }} />
          )}
          {reviewUsesBase(source) && baseOptions.length > 0 && (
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
                disabled={discarded.dirty}
                title={discarded.dirty ? 'Save or cancel the comment first' : undefined}
                data-testid="review-base-select"
                value={baseValue}
                onChange={(event) => {
                  if (keepDraft()) return;
                  const next = event.target.value;
                  if (!baseOptions.includes(next)) return;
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
          {historical && <span className="review-sources-note muted">Commits only · Working edits excluded</span>}
          {availability.note !== null && (
            <span className="review-sources-note muted" data-review-source-note>
              {availability.note}
            </span>
          )}
          {/* T102: ignore-whitespace toggle. Real `git diff -w` only for the Git
              sources; the Session snapshot source disables it with a hint. */}
          <label
            className={`review-whitespace-toggle${whitespaceActive ? ' is-active' : ''}${
              whitespaceSupported ? '' : ' is-disabled'
            }`}
            title={
              whitespaceSupported
                ? 'Hide whitespace-only changes (git diff --ignore-all-space)'
                : REVIEW_WHITESPACE_SESSION_HINT
            }
            data-review-whitespace-toggle
            data-review-ignore-whitespace={whitespaceActive ? 'true' : 'false'}
            data-review-whitespace-supported={whitespaceSupported ? 'true' : 'false'}
          >
            <input
              type="checkbox"
              className="review-whitespace-checkbox"
              data-testid="review-ignore-whitespace"
              aria-label={REVIEW_IGNORE_WHITESPACE_LABEL}
              aria-describedby={whitespaceSupported ? undefined : 'review-whitespace-hint'}
              checked={whitespaceActive}
              disabled={!whitespaceSupported}
              onChange={(event) => { if (!keepDraft()) setIgnoreWhitespace(event.target.checked); }}
            />
            <span>{REVIEW_IGNORE_WHITESPACE_LABEL}</span>
          </label>
          {!whitespaceSupported && (
            <span
              className="review-whitespace-hint muted"
              id="review-whitespace-hint"
              title={REVIEW_WHITESPACE_SESSION_HINT}
              data-review-whitespace-hint
            >
              {REVIEW_WHITESPACE_SESSION_HINT}
            </span>
          )}
          </>}
          <div className="review-toolbar-end">
            {whitespaceActive && (
              <span
                className="review-whitespace-note"
                title="Whitespace-only changes are hidden (git diff --ignore-all-space)"
                data-testid="review-whitespace-note"
                data-review-whitespace-note
              >
                Whitespace ignored
              </span>
            )}
            {summaryVisible && review !== null && (
              <span className="review-summary muted tabular" data-review-summary>
                {reviewSummary(review.totals)}
              </span>
            )}
            <div className="review-toolbar-actions" role="group" aria-label="Review actions">
              <ReviewFindButton find={find} />
              <button
                type="button"
                className={`icon-button review-action review-comments-toggle${
                  showComments ? ' is-active' : ''
                }`}
                aria-label={showComments ? 'Hide comments' : 'Show comments'}
                aria-pressed={showComments}
                title={`${showComments ? 'Hide' : 'Show'} inline comments · ${reviewCommentCountLabel(
                  workspaceCommentCount,
                )}${
                  workspaceCounts.threads > 0
                    ? ` · ${workspaceCounts.openThreads} open / ${workspaceCounts.resolvedThreads} resolved threads`
                    : ''
                } saved for this workspace`}
                data-testid="review-comments-toggle"
                data-review-comment-total={workspaceCommentCount}
                data-review-comment-open={workspaceCounts.openComments}
                data-review-comment-resolved={workspaceCounts.resolvedComments}
                data-review-thread-total={workspaceCounts.threads}
                data-review-thread-open={workspaceCounts.openThreads}
                data-review-thread-resolved={workspaceCounts.resolvedThreads}
                data-review-reply-total={workspaceCounts.replies}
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
                {...selectionActivation}
                disabled={selectionQuote === null}
                onMouseDown={(event) => {
                  // Keep the live range available for validation on click.
                  event.preventDefault();
                }}
                onClick={quoteSelectedDiff}
              >
                <QuoteIcon size={14} strokeWidth={1.9} aria-hidden="true" />
              </button>
              <button
                type="button"
                className="icon-button review-action"
                aria-label="Comment on selected lines"
                title="Comment on selected lines on one side of the diff"
                data-testid="review-comment-selection"
                {...selectionActivation}
                disabled={!allowSelectionComment || !canCommentOnSelection(selectionQuote)}
                onMouseDown={event => event.preventDefault()}
                onClick={() => commentOnSelection(selectionQuote)}
              >
                <MessageSquarePlus size={14} strokeWidth={1.9} aria-hidden="true" />
              </button>
              <button
                type="button"
                className="icon-button review-action"
                aria-label="Refresh changes"
                title="Refresh changes"
                onClick={() => { if (canReplaceEditor()) refresh(); }}
                disabled={loading || (!!fileRequest && pinnedComment)}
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
                aria-label={partialPatch ? 'Copy partial patch' : 'Copy patch'}
                title={!patchAvailable ? 'No patch content to copy'
                  : fileRequest ? 'Copy this file’s unified patch'
                  : page ? 'Copy a partial patch from page ' + page.number
                  : partialPatch ? 'Copy a partial patch from the loaded changes'
                  : 'Copy the unified patch for all changed files'}
                data-testid="review-copy-patch"
                {...pageActivation}
                aria-describedby={patchDescription}
                disabled={!patchAvailable}
                onClick={event => copyPatchText(event.currentTarget, patchBuild, partialPatch)}
              >
                <ClipboardCopy size={14} strokeWidth={1.9} aria-hidden="true" />
              </button>
              <button
                type="button"
                className="icon-button review-action review-export-patch-action"
                aria-label={partialPatch ? 'Export partial patch' : 'Export patch'}
                title={exportHint ?? (!patchAvailable ? 'No patch content to export'
                  : page ? 'Save a partial patch from page ' + page.number + '…'
                  : partialPatch ? 'Save a partial patch from the loaded changes…'
                  : 'Save the unified patch for all changed files…')}
                data-testid="review-export-patch"
                {...pageActivation}
                aria-describedby={patchDescription}
                aria-busy={patchBusy}
                disabled={!exportReady || !patchAvailable || patchBusy}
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
                aria-keyshortcuts={widthKey?.aria}
                title={shortcutTitle(expanded ? 'Restore the dock' : 'Expand Review to the full workspace width',
                  widthKey?.hint ?? '')}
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

        {workspaceCommentCount > 0 && (
          <div
            className="review-comments-bar"
            data-testid="review-comments-bar"
            data-review-comments-bar
            data-review-bar-total={workspaceCommentCount}
            data-review-bar-open={workspaceCounts.openThreads}
            data-review-bar-resolved={workspaceCounts.resolvedThreads}
            role="group"
            aria-label="Review comment threads"
          >
            <span className="review-comments-bar-counts" data-review-comments-bar-counts>
              <MessageSquare size={11} aria-hidden="true" />
              <span>
                {reviewCommentCountLabel(workspaceCommentCount)}
                {workspaceCounts.replies > 0
                  ? ` · ${reviewReplyCountLabel(workspaceCounts.replies)}`
                  : ''}
                {' · '}
                <span
                  className="review-comments-bar-open"
                  data-review-bar-open-label
                  title={`${workspaceCounts.openThreads} open ${reviewThreadCountLabel(
                    workspaceCounts.openThreads,
                  )} · ${reviewCommentCountLabel(
                    workspaceCounts.openComments,
                  )} in open threads`}
                >
                  Open ({workspaceCounts.openThreads})
                </span>
                {' · '}
                <span
                  className="review-comments-bar-resolved"
                  data-review-bar-resolved-label
                  title={`${workspaceCounts.resolvedThreads} resolved ${reviewThreadCountLabel(
                    workspaceCounts.resolvedThreads,
                  )} · ${reviewCommentCountLabel(
                    workspaceCounts.resolvedComments,
                  )}`}
                >
                  Resolved ({workspaceCounts.resolvedThreads})
                </span>
              </span>
            </span>
            <button
              type="button"
              className={`review-resolved-toggle${showResolved ? ' is-active' : ''}`}
              data-testid="review-show-resolved"
              data-review-show-resolved={showResolved ? 'true' : 'false'}
              aria-pressed={showResolved}
              aria-label="Show resolved threads"
              title={
                showResolved
                  ? 'Hide resolved threads (their bars and gutter markers)'
                  : 'Show resolved threads in the diff'
              }
              onClick={toggleShowResolved}
            >
              <CheckCheck size={12} strokeWidth={1.9} aria-hidden="true" />
              <span>Show resolved</span>
            </button>
          </div>
        )}

        {open && draftMemory && draftMemory.entries.length > 0 && !pinnedComment && !savingComment && !discarded.hidden &&
          !patchBusy && !find.open && (
          <ReviewDraftTray entries={draftMemory.entries} owner={owner}
            frame={draftScope && !context.pending && loadedFor.current?.reloadKey === reloadKey ? frame : null}
            onResume={(draft, editor) => {
              if (!parked.resume(draft)) return;
              discarded.restoreCaret(draft.caret);
              setFileCollapsed(draft.path, false);
              reopenDraft(editor);
            }}
            onDiscard={draft => {
              forgetDraft(draftMemory, draft);
              redrawDrafts(n => n + 1);
              panelRef.current?.focus({ preventScroll: true });
            }}
          />
        )}
        {displayRefresh !== refreshKey && (
          <div className="review-draft-notice" role="status">Changes pending. Review will refresh when you finish this comment.</div>
        )}
        {discarded.undo && (
          <div className="review-draft-notice" role="status" data-review-discarded>
            <span>{discarded.hidden ? 'Comment draft hidden' : 'Comment draft discarded'}</span>
            <button type="button" className="button button-quiet" disabled={savingComment || patchBusy}
              aria-label={discarded.hidden ? 'Undo hiding comment' : 'Undo discarded comment'} onClick={undoDismissal}>
              <RotateCcw size={12} aria-hidden="true" /> Undo
            </button>
          </div>
        )}
        {storageWarning && (
          <div className="review-storage-warning" role={recovered ? 'status' : 'alert'} data-review-storage-warning>
            {recovered ? <CheckCheck size={12} aria-hidden="true" /> : <AlertTriangle size={12} aria-hidden="true" />}
            <span>{storageWarning}</span>
            {recovery?.allowed && (
              <button type="button" className="button button-quiet" disabled={savingComment} ref={recoveryToggle}
                aria-expanded={recovery.confirming}
                onClick={() => recovery.setConfirming(!recovery.confirming)}>
                {recovery.confirming ? 'Cancel recovery' : 'Recover comments…'}
              </button>
            )}
            {recovery && (recovery.confirming || !recovery.allowed) && (
              <div className="review-recovery" data-review-comment-ui>
                <span>
                  {recovery.allowed
                    ? <>Back up unreadable data here and {recovery.count === 0 ? 'start with no saved comments'
                        : `restore all ${recovery.count} readable ${recovery.count === 1 ? 'comment' : 'comments'} from this window`}
                        {' '}across all projects? Anything else stays only in the backup. Retry your change afterwards.</>
                    : <>Other saved comments could not be verified. Recovery is blocked to protect your data.</>}
                  {' '}The backup may contain private code and comments from all projects.
                </span>
                <button type="button" className="button button-quiet" disabled={savingComment}
                  onClick={event => void copyBackup(event.currentTarget, () => unreadableReviewBackup(recovery.source))}>
                  Copy unreadable data as JSON
                </button>
                {recovery.allowed && (
                  <button type="button" className="button button-primary" disabled={savingComment}
                    onKeyDown={event => { if (event.repeat) event.preventDefault(); }}
                    onClick={() => {
                      recovery.recover();
                      textareaRef.current?.focus();
                    }}>Back up and recover</button>
                )}
              </div>
            )}
            {repairComments && (
              <button type="button" className="button button-quiet"
                title="Use the current saved revision in this browser. No comments will be changed or sent."
                disabled={savingComment} onClick={repairComments}>Use saved comments</button>
            )}
          </div>
        )}

        {hasBackup && (
          <details className="review-backup" data-review-comment-ui>
            <summary>Saved comment backup</summary>
            <div className="review-recovery">
              <span>This local JSON backup may contain private code and comments from all projects.</span>
              <button type="button" className="button button-quiet" disabled={savingComment}
                onClick={event => void copyBackup(event.currentTarget, savedReviewBackup)}>
                Copy backup
              </button>
            </div>
          </details>
        )}

        {loading ? (
          <div className="review-state" role="status">
            <Spinner size={16} />
            <span>{pageRead ? 'Loading page ' + pageRead.number + '…' : 'Loading changes…'}</span>
          </div>
        ) : phase === 'error' ? (
          <div className="review-state review-state-error">
            <AlertTriangle size={16} aria-hidden="true" />
            <div className="review-state-title" role="alert">
              {pageRead ? 'This page is unavailable. Refresh to start from the first page.' :
                historical ? unavailableCommits : 'Couldn’t load changes.'}
            </div>
            <button {...pageActivation} ref={retry} type="button" className="button" onClick={event => {
              if (event.currentTarget === document.activeElement) panelRef.current?.focus({ preventScroll: true });
              refresh();
            }}>
              {pageRead ? 'Refresh review' : 'Retry'}
            </button>
            {!historical && !pageRead && (
              <details className="review-state-detail" ref={errorDetails}>
                <summary>Technical details</summary>
                <pre tabIndex={0} role="region" aria-label="Review error details">{error}</pre>
              </details>
            )}
          </div>
        ) : files.length === 0 ? (
          <div className="review-empty" role="status" data-review-empty={source}>
            <FileDiff size={22} aria-hidden="true" />
            <div className="review-empty-title">{emptyMessage}</div>
            {whitespaceActive && (
              <div
                className="review-empty-hint muted"
                data-review-whitespace-empty-hint
              >
                Whitespace-only changes are hidden.
              </div>
            )}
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
            {exactPatches && (
              <div className="review-layout-note" role="status" id="review-line-endings">
                Review hides line ending changes. Copy and export keep them in complete patches.
              </div>
            )}
            {incomplete && !page && (
              <div className="review-truncated" role="status" id="review-truncation">
                <AlertTriangle size={13} aria-hidden="true" />
                <span>Some changes aren’t shown.{partialPatch && ' The patch covers only loaded changes.'}
                  {byFolder && ' Folders include only loaded files.'}</span>
              </div>
            )}
            {showFilter && (
              <div className="review-path-tools">
                <div className="review-path-filter">
                  <label className="review-path-field">
                    <Search size={13} aria-hidden="true" />
                    <input
                      ref={pathInput}
                      type="text"
                      role="searchbox"
                      aria-label="Filter changed files"
                      aria-controls="review-changed-files"
                      aria-describedby={'review-path-total' + (page ? ' review-truncation' : '') +
                        (paths.active ? ' review-path-scope' : '')}
                      placeholder={page ? 'Filter this page' : 'Filter files'}
                      autoComplete="off"
                      autoCorrect="off"
                      autoCapitalize="off"
                      spellCheck={false}
                      maxLength={MAX_REVIEW_PATH_QUERY}
                      value={pathComposition ?? pathQuery}
                      onChange={(event) => {
                        const value = event.currentTarget.value.slice(0, MAX_REVIEW_PATH_QUERY);
                        // Some WebViews batch compositionstart and the first input.
                        if (composingPath.current || (event.nativeEvent as InputEvent).isComposing) setPathComposition(value);
                        else setPathQuery(value);
                      }}
                      onCompositionStart={(event) => {
                        composingPath.current = true;
                        setPathComposition(event.currentTarget.value);
                      }}
                      onCompositionEnd={(event) => {
                        composingPath.current = false;
                        setPathQuery(event.currentTarget.value.slice(0, MAX_REVIEW_PATH_QUERY));
                        setPathComposition(null);
                      }}
                      onBlur={() => {
                        composingPath.current = false;
                        setPathComposition(null);
                      }}
                      onKeyDown={pathKey}
                    />
                  </label>
                  {pathQuery && pathComposition === null && (
                    <button type="button" className="icon-button" title="Clear file filter" aria-label="Clear file filter"
                      onMouseDown={(event) => event.preventDefault()} onClick={clearPathFilter}>
                      <X size={13} aria-hidden="true" />
                    </button>
                  )}
                  <span className="review-path-total muted tabular" role="status" aria-atomic="true" id="review-path-total">
                    {paths.files.length} of {flat.length}
                    <span className="sr-only"> loaded changed files{paths.outside ? '. Current file outside filter.' : ''}</span>
                  </span>
                  {ordered && (
                    <button type="button" className="icon-button review-folder-toggle"
                      aria-label="Group changed files by folder" aria-pressed={byFolder}
                      aria-controls="review-changed-files"
                      title={byFolder ? 'Group by status' : 'Group by folder'}
                      disabled={!canOpenFile || pinnedComment || patchBusy || savingComment || pathComposition !== null}
                      onClick={() => setFolders(value => !value)}>
                      <FolderTree size={14} aria-hidden="true" />
                    </button>
                  )}
                  <button type="button" className="icon-button" title="Previous changed file"
                    aria-label="Previous changed file" disabled={!canStep} onClick={() => stepFile(false)}>
                    <ChevronLeft size={15} aria-hidden="true" />
                  </button>
                  <button type="button" className="icon-button" title="Next changed file"
                    aria-label="Next changed file" disabled={!canStep} onClick={() => stepFile(true)}>
                    <ChevronRight size={15} aria-hidden="true" />
                  </button>
                </div>
                {paths.active && (
                  <div className="review-path-scope muted" id="review-path-scope">
                    {paths.outside && <span>Current file outside filter. </span>}
                    {page ? 'The filter only changes the file list.' : incomplete
                      ? 'File filters apply only to the ' + flat.length + ' loaded files.'
                      : 'Find, Copy patch and Export patch include all ' + flat.length + ' files.'}
                  </div>
                )}
              </div>
            )}
            {byFolder && paths.files.length && review ? (
              <ReviewFolders
                key={pathQuery}
                owner={review}
                files={paths.files}
                selected={inList ? selected : null}
                match={match ?? undefined}
                list={listRef}
                pane={diffRef}
                disabled={!canBrowse || savingComment}
                reading={readingKeys}
                shortcut={event => !!keymap && !!resolveKeymapAction(event, keymap)}
                mention={prepareMention && mentionReady ? mentions.key : undefined}
                onClickCapture={mentions.click}
                choose={chooseFile}
                render={renderFileRow}
              />
            ) : (
              <div
                ref={listRef}
                id="review-changed-files"
                className="review-groups"
                role={paths.files.length ? 'listbox' : 'status'}
                tabIndex={paths.files.length ? 0 : -1}
                aria-label={paths.files.length ? 'Changed files' : undefined}
                aria-keyshortcuts={prepareMention && mentionReady && inList && selected && selected.status !== 'deleted'
                  ? 'Shift+Enter' : undefined}
                aria-description={prepareMention && inList ? 'Shift+Enter adds an existing file path to the prompt.' : undefined}
                onClickCapture={mentions.click}
                onKeyDown={(event) => {
                  if (prepareMention && inList && event.target === event.currentTarget && selected && selected.status !== 'deleted') {
                    mentions.key(event, selected.path);
                  }
                }}
                aria-activedescendant={inList ? `review-file-${activeIndex}` : undefined}
              >
                {!paths.files.length && <div className="review-path-empty muted">No matching files</div>}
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
                      {group.files.map(file => renderFileRow(file))}
                    </div>
                  );
                })}
              </div>
            )}

            <ReviewFindBar find={find} />
            <div
              ref={diffRef}
              className="review-diff-pane"
              onFocus={event => {
                if (event.target !== event.currentTarget ||
                    (!byFolder && !event.currentTarget.closest('[data-inspector-below], [data-source-below]'))) return;
                const head = event.currentTarget.querySelector('.review-diff-head');
                if (head) revealReviewTarget(head);
              }}
              data-review-diff
              data-review-path={selected?.path ?? undefined}
              data-review-truncated={selected?.truncated || undefined}
              tabIndex={0}
              role="group"
              aria-label={selected ? `Diff for ${selected.path}` : 'Diff'}
              {...(cycleDiffFiles && reviewFileKeys)}
              {...(lineKeys && selectedAnchors.length > 0 && !selectedCollapsed && !composer && {
                'aria-description': (cycleDiffFiles ? reviewFileKeys['aria-description'] + ' ' : '') +
                  'Press Enter to navigate line comments.',
              })}
            >
              {selected !== null ? (
                <>
                  {canOpenFile && selectedCollapsible && !selectedCollapsed && selectedAnchors.length >= MIN_REVIEW_OVERVIEW_ROWS &&
                    <ReviewOverview revision={overviewRevision} path={selected.path}
                      truncated={selected.truncated} comments={showComments}
                      disabled={pinnedComment || patchBusy || savingComment || context.pending} />}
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
                      {canOpenFile && selectedCollapsible && !selectedCollapsed && (
                        <ReviewHunks file={selected} diff={displayDiff} pane={diffRef} step={hunkStep}
                          onChoose={fileTarget && !context.view ? chooseHunk : undefined}
                          partial={selected.truncated} disabled={!paneKeysEnabled || !inList || pinnedComment ||
                            savingComment || context.pending || !!selectionQuote} />
                      )}
                    </span>
                    <span className="review-diff-meta">
                      <span className="review-diff-stats tabular">
                        <span className="diff-stat-add">+{selected.additions}</span>
                        <span className="diff-stat-del">−{selected.deletions}</span>
                      </span>
                      {markScope && inList && (
                        <label {...fileActivation} className="review-mark-file tabular" title={progress + ' · Resets on refresh'}>
                          <input type="checkbox" checked={!!reviewed?.has(activeIndex)}
                            aria-label="Mark file reviewed" aria-description={progress}
                            onChange={(event) => {
                              if (event.nativeEvent.defaultPrevented) return;
                              const next = new Set(reviewed);
                              if (!next.delete(activeIndex)) next.add(activeIndex);
                              setChecked({ scope: markScope, indices: next });
                            }} />
                          <span aria-hidden="true">{reviewed?.size ?? 0}/{flat.length}</span>
                        </label>
                      )}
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
                        {canOpenFile && fileTarget && navigation && (
                          <button {...openActivation} type="button" className="icon-button review-diff-action review-open-file"
                            data-review-source-path={fileTarget.path}
                            title={fileTargetLabel(fileTarget)} aria-label={fileTargetLabel(fileTarget)}
                            onClick={(event) => {
                              // A scroll or file event can precede its render. Never move the
                              // pane at activation to make a stale match appear current.
                              const target = currentMatch && selected && layout.findViewport.current.startVisible?.() &&
                                !hasCodeSelection(diffRef.current) && !watched.changed(selected.path, selected.old_path ?? null)
                                ? currentMatch : fallback;
                              if (target) navigation.open(target, event.currentTarget);
                            }}>
                            <FileText size={13} aria-hidden="true" />
                          </button>
                        )}
                        {context.available && (
                          <button {...fileActivation} type="button"
                            className={'icon-button review-diff-action ' + (historical ? 'review-commit-context' : 'review-context')}
                            aria-label={context.pending ? context.title : historical ? 'Commit context' : 'Show unchanged lines'}
                            aria-pressed={!!context.view} aria-disabled={context.blocked || undefined}
                            aria-controls="review-diff-body" title={context.title}
                            onMouseDown={(event) => {
                              if (event.button === 0 && (context.blocked || hasCodeSelection(diffRef.current) ||
                                  document.activeElement === find.input.current)) event.preventDefault();
                            }}
                            onClick={() => {
                              if (!context.blocked && !context.pending && !hasCodeSelection(diffRef.current)) find.rememberPosition();
                              context.toggle();
                            }}>
                            <UnfoldVertical size={13} strokeWidth={1.9} aria-hidden="true" />
                            {context.pending ? 'Cancel' : historical ? 'Commit context' : 'Context'}
                          </button>
                        )}
                        {selectedCollapsible && (
                          <button type="button" className="icon-button review-diff-action review-layout"
                            aria-label="Side-by-side diff" aria-pressed={layout.preferred}
                            title={layout.preferred ? 'Return to a unified diff' : 'Show before and after side by side'}
                            data-testid="review-layout" onClick={layout.toggle}>
                            <Columns2 size={13} strokeWidth={1.9} aria-hidden="true" /> Split
                          </button>
                        )}
                        {selectedCollapsible && <ReviewWrap layout={layout} />}
                        {selectedCollapsible && (
                          <button
                            type="button"
                            className={`icon-button review-diff-action review-inline-changes${
                              inlineChanges ? ' is-active' : ''
                            }`}
                            aria-label={
                              inlineChanges
                                ? 'Hide inline word changes'
                                : 'Show inline word changes'
                            }
                            aria-pressed={inlineChanges}
                            title={
                              inlineChanges
                                ? 'Hide intra-line word highlights'
                                : 'Show intra-line word highlights'
                            }
                            data-testid="review-inline-changes"
                            data-review-inline-changes={inlineChanges ? 'true' : 'false'}
                            onClick={() => setInlineChanges((value) => !value)}
                          >
                            <SpellCheck size={13} strokeWidth={1.9} aria-hidden="true" />
                          </button>
                        )}
                        {selectedCollapsible && (
                          <button
                            {...fileActivation}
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
                          {...fileActivation}
                          type="button"
                          className="icon-button review-diff-action review-copy-file-patch"
                          aria-label="Copy file patch"
                          title={
                            filePatchAvailable
                              ? 'Copy the unified patch for this file'
                              : 'No patch content for this file'
                          }
                          data-testid="review-copy-file-patch"
                          aria-describedby={changedEndings ? 'review-line-endings' : undefined}
                          disabled={!filePatchAvailable}
                          onClick={event => { if (filePatchBuild) copyPatchText(event.currentTarget, filePatchBuild); }}
                        >
                          <Copy size={13} strokeWidth={1.9} aria-hidden="true" />
                        </button>
                        <button
                          {...fileActivation}
                          type="button"
                          className="icon-button review-diff-action review-export-file-patch"
                          aria-label="Export file patch"
                          title={exportHint ?? (filePatchAvailable
                            ? 'Save the unified patch for this file…'
                            : 'No patch content for this file')}
                          data-testid="review-export-file-patch"
                          aria-describedby={changedEndings ? 'review-line-endings' : undefined}
                          aria-busy={patchBusy}
                          disabled={!exportReady || !filePatchAvailable || patchBusy}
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
                    {context.available && (
                      <div className={context.message && !context.pending ? 'review-layout-note' : 'sr-only'}
                        role="status" data-quote-ignore>
                        {context.message ?? (context.view ? (historical ? 'Unchanged lines from the reviewed commit shown. ' :
                          'Unchanged lines shown. ') + 'Patch actions keep the original diff.' : '')}
                      </div>
                    )}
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
                    imageTarget && imageCurrent && review ? (
                      <ReviewImage target={imageTarget} changed={imageChanged} current={() => {
                        if (!imageCurrent() || getContextMenuRequest() || watched.changed(imageTarget.path, imageTarget.old)) {
                          return false;
                        }
                        const live = reviewImageTarget(view, review, selected);
                        return live?.ticket === imageTarget.ticket && live.path === imageTarget.path &&
                          live.status === imageTarget.status && live.old === imageTarget.old;
                      }} />
                    ) : (
                      <div className="review-binary muted">
                        Binary file — diff not shown
                        {reviewImageMime(selected.path) && <div>Current image preview unavailable for this review.</div>}
                        {/\.(?:svg|bmp|tiff?|ico|avif|heic)$/i.test(selected.path) && (
                          <div>Preview supports PNG, JPEG, GIF and WebP files.</div>
                        )}
                      </div>
                    )
                  ) : selected.diff.length === 0 ? (
                    <div className="review-binary muted">
                      {selected.truncated
                        ? 'Diff omitted — change limit reached.'
                        : changedEndings ? 'Only line endings changed.' : 'No textual changes.'}
                    </div>
                  ) : (
                    <>
                      {selected.truncated && (
                        <NoticeBanner
                          kind="warning"
                          text={changedEndings ? 'The exact patch exceeded the review limit. Copy and export skip this file.' : 'Diff truncated.'}
                          className="review-diff-truncated"
                        />
                      )}
                      {layout.preferred && !layout.split && (
                        <div className="review-layout-note" role="status">
                          Widen Review for side-by-side diffs.
                        </div>
                      )}
                      <div className="review-diff" id="review-diff-body" data-review-wrap={layout.wrapped}>
                        <ReviewDiff
                          path={selected.path}
                          revision={hunkOwner}
                          lineKeys={lineKeys}
                          keymap={keymap}
                          oldPath={selected.old_path ?? null}
                          diff={displayDiff}
                          threads={visibleThreads}
                          showComments={showComments}
                          showWordDiff={inlineChanges}
                          split={layout.split}
                          changeKey={changeKey}
                          findMarks={marks}
                          activeAnchorKey={composerAnchorKey}
                          activeRange={composer?.mode === 'new' ? composer.anchor : null}
                          onCommentClick={openComposerForLine}
                          renderCommentSlot={renderCommentSlot}
                        />
                      </div>
                    </>
                  )}
                  {showComments && detachedThreads.length > 0 && (
                    <section
                      className="review-comments-detached"
                      data-review-comments-detached
                      data-review-comment-ui
                      aria-label="Comments not shown in this diff"
                    >
                      <div className="review-comments-detached-head">
                        <AlertTriangle size={12} aria-hidden="true" />
                        <span>
                          {detachedCommentCount === 1
                            ? '1 comment isn’t on a line in this diff'
                            : `${detachedCommentCount} comments aren’t on a line in this diff`}
                        </span>
                        <span className="muted">
                          Kept locally — they reappear when the line does.
                        </span>
                      </div>
                      {detachedThreads.map((thread) => renderThread(thread))}
                    </section>
                  )}
                </>
              ) : (
                <div className="review-no-file muted" role="status">{missingChange ?? 'Select a file'}</div>
              )}
            </div>
          </div>
        )}
    </section>
  );
}
