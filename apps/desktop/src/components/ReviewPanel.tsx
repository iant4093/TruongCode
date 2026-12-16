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
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  AlertTriangle,
  FileDiff,
  FileMinus,
  FilePen,
  FilePlus,
  GitBranch,
  Maximize2,
  Minimize2,
  Quote as QuoteIcon,
  RefreshCw,
} from 'lucide-react';
import {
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
  reviewSummary,
  selectedReviewBase,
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
  /** Whether the Review tab is showing (kept mounted; hidden while inactive). */
  open: boolean;
  /** Active workspace session; `null` on a fresh draft thread. */
  sessionId: string | null;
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
  }, [sessionId, changeExpanded]);

  // Reopening the tab starts fresh; closing (dock closed, tab switched or
  // session changed) drops the old selection, source, base and expansion.
  useEffect(() => {
    if (!open) {
      setSelectedPath(null);
      changeExpanded(false);
      setSource('session');
      setBase(null);
    }
  }, [open, changeExpanded]);

  // Switching source or base starts at the new source's first file.
  useEffect(() => {
    setSelectedPath(null);
  }, [source, base]);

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
  }, [open, sessionId, source, base, refreshKey, reloadKey]);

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
      // T61: Esc leaves the full-width state first, then a second Esc closes.
      if (expanded) {
        changeExpanded(false);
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

  return (
    <section
      className={`dock-panel review-panel${expanded ? ' is-expanded' : ''}`}
      id="dock-panel-review"
      role="tabpanel"
      aria-labelledby="dock-tab-review"
      hidden={!open}
      inert={!open}
      tabIndex={-1}
      data-dock-panel="review"
      data-review-expanded={expanded ? 'true' : 'false'}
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
                    <span
                      className="mono review-diff-path"
                      title={selected.old_path ? `${selected.old_path} → ${selected.path}` : selected.path}
                    >
                      {selected.old_path ? `${selected.old_path} → ${selected.path}` : selected.path}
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
    </section>
  );
}
