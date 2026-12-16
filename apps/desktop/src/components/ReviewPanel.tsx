// T30 — session-wide Review pane.
//
// A read-only right-hand drawer inside the workbench: the active session's
// changed files (earliest snapshot baseline → current workspace, scoped to the
// union of that session's recorded snapshot paths) grouped as Modified / Added
// / Deleted, with the selected file's bounded unified diff below. Every
// rendering rule (grouping, summary, selection, shortcut) lives in
// `lib/review.ts`; fetching is one read-only `review_session` invoke.
//
// T49: a passage selected inside the diff pane can be quoted into the composer
// — via the shared floating Quote button (`QuoteSelectionPopover`) or the
// header `Quote selection` action (enabled while a diff selection exists) —
// as `Review · <path>`. Review keyboard navigation/scroll/copy stay unchanged.
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  AlertTriangle,
  FileDiff,
  FileMinus,
  FilePen,
  FilePlus,
  Maximize2,
  Minimize2,
  Quote as QuoteIcon,
  RefreshCw,
  X,
} from 'lucide-react';
import {
  reviewSession,
  type ReviewFileStatus,
  type SessionReview,
} from '../contract';
import {
  describeReviewError,
  edgeReviewPath,
  flattenReviewFiles,
  groupReviewFiles,
  nextReviewPath,
  reviewSummary,
} from '../lib/review';
import { QUOTE_COPY, type QuoteDraft } from '../lib/messageQuotes';
import {
  clearTranscriptSelection,
  resolveReviewQuoteSelection,
  type ReviewSelectionQuote,
} from '../lib/messageQuotesDom';
import { DiffView } from './DiffView';
import { NoticeBanner } from './Notice';
import { Spinner } from './ui';

export interface ReviewPanelProps {
  /** Whether the drawer is open (kept mounted for the slide transition). */
  open: boolean;
  /** Active workspace session; `null` on a fresh draft thread. */
  sessionId: string | null;
  /** Bumped by the shell after undo / a finished turn so an open review refreshes. */
  refreshKey: number;
  /** Platform shortcut label shown in the close tooltip. */
  shortcut: string;
  onClose: () => void;
  /** T49: add the selected diff passage to the composer's quote cards. */
  onQuote: (draft: QuoteDraft) => void;
}

type ReviewPhase = 'idle' | 'loading' | 'ready' | 'error';

const STATUS_MARK: Record<ReviewFileStatus, string> = {
  modified: 'M',
  added: 'A',
  deleted: 'D',
};

const GROUP_ICONS: Record<ReviewFileStatus, typeof FilePen> = {
  modified: FilePen,
  added: FilePlus,
  deleted: FileMinus,
};

export function ReviewPanel({
  open,
  sessionId,
  refreshKey,
  shortcut,
  onClose,
  onQuote,
}: ReviewPanelProps) {
  const [phase, setPhase] = useState<ReviewPhase>('idle');
  const [review, setReview] = useState<SessionReview | null>(null);
  const [error, setError] = useState('');
  const [selectedPath, setSelectedPath] = useState<string | null>(null);
  // T61: the drawer can temporarily take the full workspace width so long
  // paths and wide diffs are readable; closing or switching sessions resets it.
  const [expanded, setExpanded] = useState(false);
  const [selectionQuote, setSelectionQuote] = useState<ReviewSelectionQuote | null>(null);
  const [reloadKey, setReloadKey] = useState(0);
  const requestRef = useRef(0);
  const panelRef = useRef<HTMLElement | null>(null);
  const listRef = useRef<HTMLDivElement | null>(null);
  const diffRef = useRef<HTMLDivElement | null>(null);

  // Fetch whenever the drawer opens, the session changes, or the shell asks
  // for a refresh. Stale responses (quick session switches, repeated refresh)
  // are dropped by the request sequence.
  useEffect(() => {
    if (!open) return;
    const sequence = requestRef.current + 1;
    requestRef.current = sequence;
    if (sessionId === null) {
      setReview(null);
      setError('');
      setPhase('ready');
      return;
    }
    let cancelled = false;
    setPhase('loading');
    setError('');
    reviewSession(sessionId)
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
  }, [open, sessionId, refreshKey, reloadKey]);

  // A different session starts from its own first changed file.
  useEffect(() => {
    setSelectedPath(null);
    setExpanded(false);
  }, [sessionId]);

  // Reopening the drawer starts fresh; closing drops the old selection.
  useEffect(() => {
    if (!open) {
      setSelectedPath(null);
      setExpanded(false);
    }
  }, [open]);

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

  // Move keyboard focus into the drawer on open (focus returns to the trigger
  // via the shell's close handler).
  useEffect(() => {
    if (!open) return;
    const timer = window.setTimeout(() => {
      panelRef.current?.focus({ preventScroll: true });
    }, 0);
    return () => window.clearTimeout(timer);
  }, [open]);

  const files = review?.files ?? [];
  const groups = useMemo(() => groupReviewFiles(files), [files]);
  const flat = useMemo(() => flattenReviewFiles(files), [files]);
  const selected = useMemo(
    () => flat.find((file) => file.path === selectedPath) ?? null,
    [flat, selectedPath],
  );
  const activeIndex = selected === null ? -1 : flat.findIndex((file) => file.path === selected.path);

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

  const onPanelKeyDown = (event: React.KeyboardEvent<HTMLElement>) => {
    const target = event.target instanceof HTMLElement ? event.target : null;
    if (
      target &&
      (target.tagName === 'INPUT' || target.tagName === 'TEXTAREA' || target.isContentEditable)
    ) {
      return;
    }
    if (event.key === 'Escape' && !event.metaKey && !event.ctrlKey && !event.altKey && !event.shiftKey) {
      event.preventDefault();
      event.stopPropagation();
      // T61: Esc leaves the full-width state first, then a second Esc closes.
      if (expanded) {
        setExpanded(false);
        return;
      }
      onClose();
      return;
    }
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

  return (
    <div
      className={`review-slot${open ? ' is-open' : ''}${expanded ? ' is-expanded' : ''}`}
      inert={!open}
      aria-hidden={!open}
      data-review-expanded={expanded ? 'true' : 'false'}
    >
      <aside
        ref={panelRef}
        className="review-drawer"
        role="dialog"
        aria-modal="false"
        aria-label="Review changes"
        tabIndex={-1}
        onKeyDown={onPanelKeyDown}
      >
        <header className="review-heading">
          <div className="review-heading-title">
            <FileDiff size={15} aria-hidden="true" />
            <span className="review-title">Review</span>
            {summaryVisible && review !== null && (
              <span className="review-summary muted tabular" data-review-summary>
                {reviewSummary(review.totals)}
              </span>
            )}
          </div>
          <div className="review-heading-actions">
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
              className="icon-button review-action review-expand-action"
              aria-label={expanded ? 'Restore review' : 'Expand review'}
              aria-pressed={expanded}
              title={expanded ? 'Restore review to a drawer' : 'Expand review to the full workspace'}
              data-testid="review-expand-action"
              onClick={() => setExpanded((value) => !value)}
            >
              {expanded ? (
                <Minimize2 size={14} aria-hidden="true" />
              ) : (
                <Maximize2 size={14} aria-hidden="true" />
              )}
            </button>
            <button
              type="button"
              className="icon-button review-action"
              aria-label="Close review"
              title={shortcut ? `Close review (${shortcut})` : 'Close review'}
              onClick={onClose}
            >
              <X size={15} aria-hidden="true" />
            </button>
          </div>
        </header>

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
          <div className="review-empty" role="status">
            <FileDiff size={22} aria-hidden="true" />
            <div className="review-empty-title">No changes in this session.</div>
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
                          title={file.path}
                          onClick={() => setSelectedPath(file.path)}
                        >
                          <span
                            className={`review-mark review-mark-${file.status}`}
                            aria-hidden="true"
                          >
                            {STATUS_MARK[file.status]}
                          </span>
                          <span className="review-row-path mono">{file.path}</span>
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
                  <div className="review-diff-head">
                    <span className="mono review-diff-path" title={selected.path}>
                      {selected.path}
                    </span>
                    <span className="review-diff-stats tabular" aria-hidden="true">
                      <span className="diff-stat-add">+{selected.additions}</span>
                      <span className="diff-stat-del">−{selected.deletions}</span>
                    </span>
                  </div>
                  {selected.binary ? (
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
                      <div className="review-diff">
                        <DiffView diff={selected.diff} hideFileHeader />
                      </div>
                    </>
                  )}
                </>
              ) : (
                <div className="review-no-file muted">Select a file</div>
              )}
            </div>
          </div>
        )}
      </aside>
    </div>
  );
}
