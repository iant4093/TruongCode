// T77 — unified diff renderer for the Review tab that also exposes per-line
// comment anchors. It keeps the exact `.diff-view` / `.diff-line` / `.diff-ln`
// / `.diff-sign` / `.diff-text` structure of `DiffView` so the T49 selection
// quote pipeline (`messageQuotesDom.ts`) and the existing Review DOM contracts
// keep working, and adds:
//   - a quiet comment button in the line gutter (always keyboard-focusable;
//     visible on hover/focus and whenever the line already has comments);
//   - a comment count marker on lines with comments;
//   - a slot below each line for inline comment threads/composers.
//
// T97: the slot now renders whole threads (root + replies) instead of a flat
// card list. The gutter marker counts every visible comment in the line's
// threads (root + replies); when every visible thread on the line is resolved
// it becomes a muted check instead of the warm comment icon (the count stays).
// `ReviewPanel` passes only the threads that pass the "Show resolved" filter,
// so hiding resolved threads also hides their markers and count contribution.
//
// T92 adds lazy, theme-aware Shiki syntax highlighting:
//   - the parsed diff stays the source of truth for text, anchors and copy;
//     tokens are data rendered as React text spans, never HTML;
//   - each hunk's old side (context + removed) and new side (context + added)
//     are tokenized separately with the same path-derived language, so removed
//     lines are highlighted too;
//   - plain text renders first and is replaced by token spans only once the
//     lazy highlighter is ready (same DOM structure, same textContent, stable
//     row keys → no reflow/flash); appearance changes re-tokenize in place;
//   - unknown languages and oversized diffs (>500 changed lines / >1 MiB) stay
//     plain; every highlighted line is verified to reproduce the raw line
//     exactly or it falls back to plain text.
//
// Each rendered line maps 1:1 to a real parsed diff line: `+` and context rows
// anchor to the new-file line number, `-` rows anchor to the old-file line
// number (context is anchored to the new side — there is one marker per row).
import { Fragment, useEffect, useMemo, useState } from 'react';
import type { CSSProperties, ReactNode } from 'react';
import { Check, MessageSquare, MessageSquarePlus } from 'lucide-react';
import { parseUnifiedDiff } from '../lib/diff';
import { ensureHighlighter, isHighlighterReady } from '../lib/highlight';
import { APPEARANCE_CHANGE_EVENT } from '../lib/preferences';
import {
  anchorForDiffLine,
  groupThreadsByAnchor,
  reviewCommentCountLabel,
  type ReviewAnchorLine,
  type ReviewThread,
} from '../lib/reviewComments';
import {
  buildReviewHighlight,
  mergeHighlightSegments,
  reviewHighlightFallbackReason,
  reviewHighlightKey,
  reviewLanguageForPath,
  type ReviewHighlightSegment,
} from '../lib/reviewHighlight';

const SIGN = {
  context: ' ',
  add: '+',
  remove: '-',
} as const;

function tokenStyle(segment: ReviewHighlightSegment): CSSProperties | undefined {
  const style: CSSProperties = {};
  if (segment.color !== undefined) style.color = segment.color;
  if (segment.italic) style.fontStyle = 'italic';
  if (segment.bold) style.fontWeight = 700;
  const decoration = [
    segment.underline ? 'underline' : '',
    segment.strike ? 'line-through' : '',
  ]
    .filter((part) => part.length > 0)
    .join(' ');
  if (decoration.length > 0) style.textDecoration = decoration;
  return Object.keys(style).length > 0 ? style : undefined;
}

/** Token spans for one line; textContent equals the raw line (verified upstream). */
function HighlightedLine({ segments }: { segments: readonly ReviewHighlightSegment[] }) {
  const merged = mergeHighlightSegments(segments);
  return (
    <>
      {merged.map((segment, index) => (
        <span
          // Token order is stable for a given line/theme; index keys keep the
          // spans stable across comment/composer re-renders.
          key={index}
          className="diff-token"
          style={tokenStyle(segment)}
        >
          {segment.text}
        </span>
      ))}
    </>
  );
}

export interface ReviewDiffProps {
  /** Review file path (the anchor's `path`). */
  path: string;
  /** Original path for renames/deletions, when the review row knows one. */
  oldPath?: string | null;
  /** Unified diff text for the selected file. */
  diff: string;
  /**
   * T97: resolved threads against this file's current anchors (detached
   * excluded), already filtered by the "Show resolved" toggle.
   */
  threads: readonly ReviewThread[];
  /** Whether inline threads/composers render; gutter markers stay visible. */
  showComments: boolean;
  /** Anchor key whose composer is open (for active styling), or null. */
  activeAnchorKey?: string | null;
  /** Open the inline composer for a line (ReviewPanel also reveals comments). */
  onCommentClick: (anchor: ReviewAnchorLine) => void;
  /** Render the thread and/or composer under a commented or active line. */
  renderCommentSlot?: (
    anchor: ReviewAnchorLine,
    threads: readonly ReviewThread[],
  ) => ReactNode;
}

export function ReviewDiff({
  path,
  oldPath = null,
  diff,
  threads,
  showComments,
  activeAnchorKey = null,
  onCommentClick,
  renderCommentSlot,
}: ReviewDiffProps) {
  const files = useMemo(() => parseUnifiedDiff(diff), [diff]);
  const grouped = useMemo(() => groupThreadsByAnchor(threads), [threads]);

  // T92: lazy highlighter readiness + appearance ticks. Highlighting only
  // starts once a render has a diff there is something to highlight; unknown
  // paths / oversized diffs never trigger the Shiki chunk download.
  const language = useMemo(() => reviewLanguageForPath(path), [path]);
  const fallbackReason = useMemo(
    () => reviewHighlightFallbackReason(diff, path, files),
    [diff, path, files],
  );
  const highlightable = fallbackReason === null && files.length > 0;
  const [highlightReady, setHighlightReady] = useState<boolean>(() => isHighlighterReady());
  const [highlightFailed, setHighlightFailed] = useState(false);
  const [appearanceTick, setAppearanceTick] = useState(0);

  useEffect(() => {
    if (!highlightable || highlightReady) return undefined;
    let cancelled = false;
    void ensureHighlighter().then((ok) => {
      if (cancelled) return;
      if (ok) setHighlightReady(true);
      else setHighlightFailed(true);
    });
    return () => {
      cancelled = true;
    };
  }, [highlightable, highlightReady]);

  useEffect(() => {
    if (typeof window === 'undefined') return undefined;
    const onAppearanceChange = () => setAppearanceTick((tick) => tick + 1);
    window.addEventListener(APPEARANCE_CHANGE_EVENT, onAppearanceChange);
    return () => window.removeEventListener(APPEARANCE_CHANGE_EVENT, onAppearanceChange);
  }, []);

  // Synchronous tokenization once Shiki is ready; memoized on the diff/path/
  // theme so comment/composer state changes never re-tokenize. On a theme
  // switch the appearance tick recomputes colors in the same render (no
  // intermediate plain state, no layout shift).
  const highlight = useMemo(
    () =>
      highlightable
        ? buildReviewHighlight(diff, path, { parsed: files, ready: highlightReady })
        : null,
    [highlightable, diff, path, files, highlightReady, appearanceTick],
  );
  const highlightState =
    highlight !== null
      ? 'shiki'
      : fallbackReason ?? (highlightReady || highlightFailed ? 'unavailable' : 'loading');

  if (files.length === 0) {
    return (
      <pre className="diff-raw mono" aria-label="Raw diff">
        {diff}
      </pre>
    );
  }

  return (
    <div
      className="diff-view review-diff-view"
      aria-label="Unified diff"
      data-review-highlight={highlightState}
      data-review-language={language ?? undefined}
    >
      {files.map((file, fileIndex) => (
        <section
          className="diff-file"
          key={`${file.oldPath ?? ''}:${file.newPath ?? ''}:${fileIndex}`}
        >
          {file.hunks.map((hunk, hunkIndex) => (
            <div className="diff-hunk" key={`${hunk.header}:${hunkIndex}`}>
              <div className="diff-hunk-head mono">
                {hunk.header}
                {hunk.section ? ` ${hunk.section}` : ''}
              </div>
              <div className="diff-lines" role="group" aria-label={hunk.header}>
                {hunk.lines.map((line, lineIndex) => {
                  const anchor = anchorForDiffLine(line, {
                    path,
                    oldPath,
                    hunkKey: hunk.header,
                  });
                  const lineThreads = grouped.get(anchor.key) ?? [];
                  const count = lineThreads.reduce(
                    (total, thread) => total + thread.commentCount,
                    0,
                  );
                  const hasComments = count > 0;
                  const allResolved =
                    hasComments && lineThreads.every((thread) => thread.resolved);
                  const openThreads = lineThreads.filter((thread) => !thread.resolved).length;
                  const active = activeAnchorKey === anchor.key;
                  const sideSuffix = anchor.side === 'old' ? ' (old)' : '';
                  const label = `Comment on line ${anchor.line}${sideSuffix}`;
                  const countLabel = reviewCommentCountLabel(count);
                  const showSlot = active || (showComments && hasComments);
                  // T92: accessible code-row label (kind + line number); the
                  // code text itself stays the visible/selectable `.diff-text`.
                  const rowLabel =
                    line.kind === 'add'
                      ? `Added line ${anchor.line}`
                      : line.kind === 'remove'
                        ? `Removed old line ${anchor.line}`
                        : `Context line ${anchor.line}`;
                  const segments = highlight?.get(
                    reviewHighlightKey(fileIndex, hunkIndex, lineIndex),
                  );
                  const highlighted = line.text.length > 0 && (segments?.length ?? 0) > 0;
                  let content: ReactNode;
                  if (line.text.length === 0) {
                    // Match the pre-T92 DOM: an empty code line is one space so
                    // the row keeps its line height/selectable width.
                    content = ' ';
                  } else if (highlighted && segments !== undefined) {
                    content = <HighlightedLine segments={segments} />;
                  } else {
                    content = line.text;
                  }
                  return (
                    <Fragment key={lineIndex}>
                      <div
                        className={`diff-line diff-line-${line.kind}${
                          hasComments ? ' has-review-comments' : ''
                        }${allResolved ? ' has-resolved-comments' : ''}${
                          active ? ' is-comment-target' : ''
                        }`}
                        role="group"
                        aria-label={rowLabel}
                        data-review-anchor={anchor.key}
                        data-review-anchor-side={anchor.side}
                        data-review-anchor-line={anchor.line}
                      >
                        <button
                          type="button"
                          className={`review-line-comment-button${
                            hasComments ? ' has-comments' : ''
                          }${allResolved ? ' is-resolved' : ''}${
                            active ? ' is-active' : ''
                          }`}
                          data-review-comment-button={anchor.key}
                          data-review-comment-resolved={allResolved ? 'true' : 'false'}
                          aria-label={
                            hasComments
                              ? allResolved
                                ? `${label} — ${countLabel}, resolved`
                                : `${label} — ${countLabel}`
                              : label
                          }
                          title={
                            hasComments
                              ? allResolved
                                ? `${countLabel} on this line · all resolved — add another`
                                : `${countLabel} on this line · ${openThreads} open — add another`
                              : `Add a comment on line ${anchor.line}`
                          }
                          onClick={() => onCommentClick(anchor)}
                        >
                          {allResolved ? (
                            <Check size={11} strokeWidth={2.2} aria-hidden="true" />
                          ) : hasComments ? (
                            <MessageSquare size={10} strokeWidth={2} aria-hidden="true" />
                          ) : (
                            <MessageSquarePlus size={11} strokeWidth={1.9} aria-hidden="true" />
                          )}
                          {hasComments && (
                            <span
                              className="review-line-comment-count tabular"
                              data-review-comment-count={count}
                              data-review-comment-open={openThreads}
                              aria-hidden="true"
                            >
                              {count}
                            </span>
                          )}
                        </button>
                        <span className="diff-ln" aria-hidden="true">
                          {line.oldLine ?? ''}
                        </span>
                        <span className="diff-ln" aria-hidden="true">
                          {line.newLine ?? ''}
                        </span>
                        <span className="diff-sign" aria-hidden="true">
                          {SIGN[line.kind]}
                        </span>
                        <span
                          className="diff-text"
                          data-review-highlighted={highlighted ? 'true' : 'false'}
                        >
                          {content}
                        </span>
                      </div>
                      {line.noNewline && (
                        <div className="diff-nonl mono">\ No newline at end of file</div>
                      )}
                      {showSlot && (
                        <div
                          className="review-comment-thread"
                          data-review-comment-thread={anchor.key}
                          data-review-comment-ui
                        >
                          {renderCommentSlot?.(anchor, lineThreads)}
                        </div>
                      )}
                    </Fragment>
                  );
                })}
              </div>
            </div>
          ))}
        </section>
      ))}
    </div>
  );
}
