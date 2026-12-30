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
// T102 adds intra-line word-level highlighting on paired removed/added lines:
//   - `lib/reviewWordDiff.ts` tokenizes each paired line (words / whitespace /
//     punctuation), LCS-matches tokens and returns changed ranges per side;
//     pairing is skipped for low-similarity pairs, wildly different counts,
//     over-cap lines and files (>500 changed lines);
//   - changed ranges are overlaid on the T92 Shiki token spans (tokens split at
//     range boundaries, same inline token colours) or on plain text when Shiki
//     is not available, adding `.diff-word.diff-word-add` / `-remove`
//     background spans; the raw `.diff-text` textContent stays exactly the
//     code line (T49 quoting, T77/T97 anchors and copy still see raw text);
//   - a malformed/overlapping overlay is rejected and falls back to plain or
//     token text, never altering a character.
//
// Each rendered line maps 1:1 to a real parsed diff line: `+` and context rows
// anchor to the new-file line number, `-` rows anchor to the old-file line
// number (context is anchored to the new side — there is one marker per row).
import { Fragment, useEffect, useMemo, useRef } from 'react';
import type { ReactNode } from 'react';
import { beginSyntaxPointer, useSyntaxPaint } from '../lib/syntaxPointer';
import { Check, MessageSquare, MessageSquarePlus } from 'lucide-react';
import { markText } from './DiffView';
import { parseUnifiedDiff } from '../lib/diff';
import { diffFileHeading, diffLineLabel, numberedHunks } from '../lib/diffAccessibility';
import type { ReviewFindMark, ReviewFindMarks } from '../lib/reviewFind';
import { reviewQuotePaths } from '../lib/reviewQuoteRange';
import { reviewSplitRows } from '../lib/reviewLayout';
import { useReviewActivation } from '../lib/reviewActivation';
import { canStepReview, useReviewLines } from '../lib/reviewKeys';
import type { EffectiveKeymap } from '../lib/keymap';
import { splitReviewSelectionText } from '../lib/messageQuotesDom';
import { emitToast } from '../lib/toastBus';
import { HighlightedLine, tokenStyle, useCodeHighlight } from './CodeTokens';
import {
  anchorForDiffLine,
  groupThreadsByAnchor,
  reviewAnchorKey,
  reviewCommentCountLabel,
  type ReviewAnchorLine,
  type ReviewThread,
} from '../lib/reviewComments';
import {
  buildReviewHighlight,
  mergeHighlightSegments,
  type ReviewHighlightSegment,
  reviewHighlightFallbackReason,
  reviewHighlightKey,
  reviewLanguageForPath,
} from '../lib/reviewHighlight';
import {
  buildReviewWordDiff,
  overlayReviewWordRanges,
  reviewWordRangesAt,
  splitReviewWordRanges,
  type ReviewWordRange,
  type ReviewWordSegment,
} from '../lib/reviewWordDiff';

const SIGN = {
  context: ' ',
  add: '+',
  remove: '-',
} as const;

function tokenLine(
  segments: readonly ReviewHighlightSegment[], side: 'old' | 'new', marks?: readonly ReviewFindMark[],
) {
  return marks ? <HighlightedWordLine side={side} marks={marks} segments={mergeHighlightSegments(segments)} />
    : <HighlightedLine segments={segments} />;
}

/** Word-side class/data helpers shared by the Shiki-overlay and plain paths. */
function wordChangeClass(side: 'old' | 'new'): string {
  return side === 'new' ? 'diff-word diff-word-add' : 'diff-word diff-word-remove';
}

function wordChangeKind(side: 'old' | 'new'): 'added' | 'removed' {
  return side === 'new' ? 'added' : 'removed';
}

/**
 * T92 token colors + T102 word marks: each changed slice keeps the token's
 * inline style and adds `.diff-word`; unchanged slices stay plain `.diff-token`.
 */
function HighlightedWordLine({
  segments,
  side,
  marks,
}: {
  marks?: readonly ReviewFindMark[];
  segments: readonly (ReviewHighlightSegment & { changed?: boolean })[];
  side: 'old' | 'new';
}) {
  const render = markText(marks);
  return (
    <>
      {segments.map((segment, index) => (
        <span
          key={index}
          className={`diff-token${segment.changed ? ` ${wordChangeClass(side)}` : ''}`}
          style={tokenStyle(segment)}
          data-review-word-change={segment.changed ? wordChangeKind(side) : undefined}
          title={segment.changed ? 'Changed word' : undefined}
        >
          {render(segment.text)}
        </span>
      ))}
    </>
  );
}

/** Plain-text word marks (unknown language / Shiki not ready): no token colors. */
function WordTextLine({
  segments,
  side,
  marks,
}: {
  marks?: readonly ReviewFindMark[];
  segments: readonly ReviewWordSegment[];
  side: 'old' | 'new';
}) {
  const render = markText(marks);
  return (
    <>
      {segments.map((segment, index) =>
        segment.changed ? (
          <span
            key={index}
            className={wordChangeClass(side)}
            data-review-word-change={wordChangeKind(side)}
            title="Changed word"
          >
            {render(segment.text)}
          </span>
        ) : (
          <Fragment key={index}>{render(segment.text)}</Fragment>
        ),
      )}
    </>
  );
}

/** Exactness guard: an overlay/split is used only when it reproduces `raw`. */
function joinedText(segments: readonly { text: string }[] | null | undefined): string | null {
  if (segments === null || segments === undefined) return null;
  return segments.map((segment) => segment.text).join('');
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
  activeRange?: ReviewAnchorLine | null;
  changeKey?: string | null;
  findMarks?: ReviewFindMarks;
  /** Open the inline composer for a line (ReviewPanel also reveals comments). */
  onCommentClick: (anchor: ReviewAnchorLine, extend?: boolean) => void;
  revision?: symbol;
  lineKeys?: boolean;
  keymap?: EffectiveKeymap;
  /**
   * T102: show intra-line word marks (default true). ReviewPanel's optional
   * "Inline changes" toggle can turn them off without touching the diff text.
   */
  showWordDiff?: boolean;
  /** Already accounts for the measured pane width. */
  split?: boolean;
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
  activeRange = null,
  changeKey = null,
  findMarks,
  onCommentClick,
  revision,
  lineKeys = true,
  keymap,
  showWordDiff = true,
  split = false,
  renderCommentSlot,
}: ReviewDiffProps) {
  const files = useMemo(() => parseUnifiedDiff(diff), [diff]);
  const numbered = useMemo(() => numberedHunks(files), [files]);
  const quotePaths = useMemo(() => reviewQuotePaths(diff, files, path, oldPath), [diff, files, path, oldPath]);
  const grouped = useMemo(() => groupThreadsByAnchor(threads), [threads]);
  const savedRanges = useMemo(() => {
    const keys = new Set<string>();
    if (showComments) for (const { root } of threads) {
      const span = root.anchor;
      if (root.status !== 'current' || span?.endLine === undefined) continue;
      for (let i = span.line; i <= span.endLine; i++) keys.add(reviewAnchorKey(span.side, i));
    }
    return keys;
  }, [threads, showComments]);
  const grid = useMemo(() => split ? files.map((file) => file.hunks.map(reviewSplitRows)) : null, [files, split]);
  const view = useRef<HTMLDivElement>(null);
  const owner = useMemo(() => Symbol(), [files, path, oldPath, revision]);
  const lines = useReviewLines(view, owner, split);
  const activation = useReviewActivation(owner);

  useEffect(() => {
    const root = view.current;
    if (!split || !root) return;
    const copy = (event: ClipboardEvent) => {
      if (event.defaultPrevented || (event.target instanceof Element &&
          event.target.closest('textarea, input, [contenteditable], [data-review-comment-ui]'))) return;
      const selection = window.getSelection();
      if (!selection || selection.rangeCount !== 1 || selection.isCollapsed || !root.contains(selection.anchorNode)) return;
      const text = splitReviewSelectionText(selection.getRangeAt(0));
      if (text === null) return;
      event.preventDefault();
      if (!text) emitToast('info', 'Select text in one diff column to copy it.');
      else event.clipboardData?.setData('text/plain', text);
    };
    document.addEventListener('copy', copy);
    return () => document.removeEventListener('copy', copy);
  }, [split, files]);
  // T102: token-level changed ranges for paired add/remove lines. Memoized on
  // the diff/parsed files/toggle, so comments, selection and collapse never
  // recompute it.
  const wordDiff = useMemo(
    () => (showWordDiff ? buildReviewWordDiff(diff, { parsed: files }) : null),
    [diff, files, showWordDiff],
  );

  // T92: lazy highlighter readiness + appearance ticks. Highlighting only
  // starts once a render has a diff there is something to highlight; unknown
  // paths / oversized diffs never trigger the Shiki chunk download.
  const language = useMemo(() => reviewLanguageForPath(path), [path]);
  const fallbackReason = useMemo(
    () => reviewHighlightFallbackReason(diff, path, files),
    [diff, path, files],
  );
  const highlightable = fallbackReason === null && files.length > 0;
  const { highlightReady, highlightFailed, appearanceTick } = useCodeHighlight(highlightable ? language : null);

  const source = useMemo(() => highlightable ? Symbol() : null, [highlightable, files, path, oldPath]);
  const paint = useSyntaxPaint(view, source, highlightReady, appearanceTick, 'selection');
  // Neither comment updates nor selection changes re-tokenize the diff.
  const highlight = useMemo(
    () =>
      highlightable
        ? buildReviewHighlight(diff, path, { parsed: files, ready: paint.ready })
        : null,
    [highlightable, diff, path, files, paint],
  );
  const highlightState =
    highlight !== null
      ? 'shiki'
      : fallbackReason ?? (paint.ready || highlightFailed ? 'unavailable' : 'loading');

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
      ref={view}
      role="group"
      aria-label={split ? 'Side-by-side diff' : 'Unified diff'}
      data-review-layout={split ? 'split' : 'unified'}
      data-review-old-path={quotePaths?.old}
      data-review-new-path={quotePaths?.new}
      onPointerDownCapture={(event) => {
        if (!(event.target instanceof Element)) return;
        if (source && event.target.closest('.diff-text')) beginSyntaxPointer(event);
        if (!split) return;
        const column = event.target.closest('[data-review-column]')?.getAttribute('data-review-column');
        if (column) event.currentTarget.dataset.selecting = column;
        else delete event.currentTarget.dataset.selecting;
      }}
      data-review-highlight={highlightState}
      data-review-language={language ?? undefined}
      data-review-word-diff={wordDiff !== null ? 'on' : 'off'}
    >
      {split && <div className="review-column-labels" aria-hidden="true" data-quote-ignore>
        <span>Before</span><span>After</span>
      </div>}
      {files.map((file, fileIndex) => (
        <section
          className="diff-file"
          role={files.length > 1 ? 'group' : undefined}
          aria-label={files.length > 1 ? diffFileHeading(file, fileIndex) : undefined}
          key={`${file.oldPath ?? ''}:${file.newPath ?? ''}:${fileIndex}`}
        >
          {file.hunks.map((hunk, hunkIndex) => (
            <div className="diff-hunk" key={`${hunk.header}:${hunkIndex}`}>
              <div className="diff-hunk-head mono">
                <span aria-hidden="true">{hunk.header}</span>
              </div>
              <div className="diff-lines" role="group" aria-label={hunk.header}>
                {hunk.lines.map((line, lineIndex) => {
                  const gridRow = grid?.[fileIndex]?.[hunkIndex]?.[lineIndex];
                  const side = line.kind === 'remove' ? 'old' : 'new';
                  const column = split ? side : undefined;
                  const gridColumn = side === 'old' ? 1 : 2;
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
                  const inDraft = activeRange?.endLine !== undefined && anchor.side === activeRange.side &&
                    anchor.line >= activeRange.line && anchor.line <= activeRange.endLine;
                  const range = inDraft ? 'active' : savedRanges.has(anchor.key) ? 'saved' : undefined;
                  const sideSuffix = anchor.side === 'old' ? ' (old)' : '';
                  const label = `Comment on line ${anchor.line}${sideSuffix}`;
                  const countLabel = reviewCommentCountLabel(count);
                  const showSlot = active || (showComments && hasComments);
                  const rowLabel = diffLineLabel(line, numbered.has(hunk), split);
                  const lineKey = reviewHighlightKey(fileIndex, hunkIndex, lineIndex);
                  const segments = highlight?.get(lineKey);
                  const marks = findMarks?.get(lineKey);
                  const highlighted = line.text.length > 0 && (segments?.length ?? 0) > 0;
                  // T102: only paired removed/added lines carry word ranges;
                  // context lines, pure additions/deletions and unpaired rows
                  // stay untouched.
                  const wordSide: 'old' | 'new' | null =
                    line.kind === 'remove' ? 'old' : line.kind === 'add' ? 'new' : null;
                  const wordRanges: readonly ReviewWordRange[] =
                    wordSide === null
                      ? []
                      : reviewWordRangesAt(
                          wordDiff,
                          lineKey,
                          wordSide,
                        );
                  const hasWordMarks = line.text.length > 0 && wordRanges.length > 0;
                  let content: ReactNode;
                  if (line.text.length === 0) {
                    // Match the pre-T92 DOM: an empty code line is one space so
                    // the row keeps its line height/selectable width.
                    content = ' ';
                  } else if (
                    hasWordMarks &&
                    wordSide !== null &&
                    highlighted &&
                    segments !== undefined
                  ) {
                    // T92 + T102: split Shiki tokens at word-range boundaries
                    // and keep each token's inline colour/style.
                    const overlay = overlayReviewWordRanges(segments, wordRanges);
                    content =
                      overlay !== null && joinedText(overlay) === line.text ? (
                        <HighlightedWordLine segments={overlay} side={wordSide} marks={marks} />
                      ) : (
                        tokenLine(segments, side, marks)
                      );
                  } else if (hasWordMarks && wordSide !== null) {
                    // Plain path (unknown language / Shiki loading/failed):
                    // word marks still render, with no token colours.
                    const plain = splitReviewWordRanges(line.text, wordRanges);
                    content =
                      plain !== null && joinedText(plain) === line.text ? (
                        <WordTextLine segments={plain} side={wordSide} marks={marks} />
                      ) : (
                        marks ? markText(marks)(line.text) : line.text
                      );
                  } else if (highlighted && segments !== undefined) {
                    content = tokenLine(segments, side, marks);
                  } else {
                    content = marks ? markText(marks)(line.text) : line.text;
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
                        style={gridRow ? { gridRow, gridColumn } : undefined}
                        data-review-column={column}
                        data-review-anchor={anchor.key}
                        data-review-hit={marks?.length ? marks.some(mark => mark.current) ? 'current' : 'match' : undefined}
                        data-review-range={range}
                        data-review-change={anchor.key === changeKey || undefined}
                        tabIndex={anchor.key === changeKey ? -1 : undefined}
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
                          tabIndex={-1}
                          {...activation}
                          onFocus={event => lines.focus(event.currentTarget)}
                          aria-keyshortcuts="Shift+Enter Shift+Space"
                          aria-description={
                            (inDraft ? 'In selected range. ' : range ? 'In a commented range. ' : '') +
                            (lineKeys ? 'Use arrows, Home, End and Page Up or Down to move. Press C or Enter to comment. ' : '') +
                            'Shift-click or press Shift+Enter to extend a new comment to this line.'
                          }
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
                          onMouseDown={event => {
                            if (event.shiftKey && event.button === 0 && !event.ctrlKey && !event.metaKey &&
                                !event.altKey) event.preventDefault();
                          }}
                          onClick={event => {
                            if (event.shiftKey && !event.ctrlKey && !event.metaKey && !event.altKey) {
                              onCommentClick(anchor, true);
                            } else onCommentClick(anchor);
                          }}
                          onKeyDown={event => {
                            if (!event.ctrlKey && !event.altKey && !event.metaKey &&
                                (event.key === 'Enter' || event.key === ' ') &&
                                (!lineKeys || !canStepReview(event.currentTarget))) {
                              event.preventDefault();
                              return;
                            }
                            if (!event.shiftKey) {
                              lines.key(event, lineKeys, keymap);
                              return;
                            }
                            if (event.ctrlKey || event.metaKey || event.altKey ||
                                (event.key !== 'Enter' && event.key !== ' ')) return;
                            event.preventDefault();
                            event.stopPropagation();
                            if (!event.repeat && !event.nativeEvent.isComposing && event.keyCode !== 229 &&
                                !event.getModifierState('AltGraph')) onCommentClick(anchor, true);
                          }}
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
                        <span className="diff-ln" aria-hidden="true" data-line-side="old">
                          {line.oldLine ?? ''}
                        </span>
                        <span className="diff-ln" aria-hidden="true" data-line-side="new">
                          {line.newLine ?? ''}
                        </span>
                        <span className="diff-sign" aria-hidden="true">
                          {SIGN[line.kind]}
                        </span>
                        <span
                          className="diff-text"
                          data-review-column={column}
                          data-review-old-line={column !== 'new' ? line.oldLine ?? undefined : undefined}
                          data-review-new-line={line.newLine ?? undefined}
                          data-review-blank={!line.text ? '' : undefined}
                          data-review-highlighted={highlighted ? 'true' : 'false'}
                          data-review-word-diff={hasWordMarks ? 'true' : 'false'}
                        >
                          {content}
                        </span>
                      </div>
                      {line.noNewline && (
                        <div className="diff-nonl mono" data-review-column={column}
                          style={gridRow ? { gridRow: gridRow + 1, gridColumn } : undefined}>\ No newline at end of file</div>
                      )}
                      {showSlot && (
                        <div
                          className="review-comment-thread"
                          data-review-comment-thread={anchor.key}
                          style={gridRow ? { gridRow: gridRow + (side === 'old' ? 2 : 3), gridColumn: '1 / -1' } : undefined}
                          data-review-comment-ui
                        >
                          {renderCommentSlot?.(anchor, lineThreads)}
                        </div>
                      )}
                      {/* Context gets a visual old-side copy. Its single real
                          anchor, keyboard target and thread stay on the new side. */}
                      {gridRow && line.kind === 'context' && (
                        <>
                          <div className="diff-line diff-line-context review-old-context" aria-hidden="true"
                            style={{ gridRow, gridColumn: 1 }} data-review-column="old">
                            <span className="diff-ln">{line.oldLine}</span>
                            <span className="diff-sign"> </span>
                            <span className="diff-text" data-review-column="old" data-review-old-line={line.oldLine ?? undefined}
                              data-review-blank={!line.text ? '' : undefined}>{content}</span>
                          </div>
                          {line.noNewline && <div className="diff-nonl mono" aria-hidden="true" data-review-column="old"
                            style={{ gridRow: gridRow + 1, gridColumn: 1 }}>\ No newline at end of file</div>}
                        </>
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
