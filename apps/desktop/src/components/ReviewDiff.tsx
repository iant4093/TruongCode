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
// Each rendered line maps 1:1 to a real parsed diff line: `+` and context rows
// anchor to the new-file line number, `-` rows anchor to the old-file line
// number (context is anchored to the new side — there is one marker per row).
import { Fragment, useMemo } from 'react';
import type { ReactNode } from 'react';
import { MessageSquare, MessageSquarePlus } from 'lucide-react';
import { parseUnifiedDiff } from '../lib/diff';
import {
  anchorForDiffLine,
  groupCommentsByAnchor,
  reviewCommentCountLabel,
  type ResolvedReviewComment,
  type ReviewAnchorLine,
} from '../lib/reviewComments';

const SIGN = {
  context: ' ',
  add: '+',
  remove: '-',
} as const;

export interface ReviewDiffProps {
  /** Review file path (the anchor's `path`). */
  path: string;
  /** Original path for renames/deletions, when the review row knows one. */
  oldPath?: string | null;
  /** Unified diff text for the selected file. */
  diff: string;
  /** Comments resolved against this file's current anchors (detached excluded). */
  comments: readonly ResolvedReviewComment[];
  /** Whether inline threads/composers render; gutter markers stay visible. */
  showComments: boolean;
  /** Anchor key whose composer is open (for active styling), or null. */
  activeAnchorKey?: string | null;
  /** Open the inline composer for a line (ReviewPanel also reveals comments). */
  onCommentClick: (anchor: ReviewAnchorLine) => void;
  /** Render the thread and/or composer under a commented or active line. */
  renderCommentSlot?: (
    anchor: ReviewAnchorLine,
    comments: readonly ResolvedReviewComment[],
  ) => ReactNode;
}

export function ReviewDiff({
  path,
  oldPath = null,
  diff,
  comments,
  showComments,
  activeAnchorKey = null,
  onCommentClick,
  renderCommentSlot,
}: ReviewDiffProps) {
  const files = useMemo(() => parseUnifiedDiff(diff), [diff]);
  const grouped = useMemo(() => groupCommentsByAnchor(comments), [comments]);

  if (files.length === 0) {
    return (
      <pre className="diff-raw mono" aria-label="Raw diff">
        {diff}
      </pre>
    );
  }

  return (
    <div className="diff-view review-diff-view" aria-label="Unified diff">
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
                  const lineComments = grouped.get(anchor.key) ?? [];
                  const count = lineComments.length;
                  const hasComments = count > 0;
                  const active = activeAnchorKey === anchor.key;
                  const sideSuffix = anchor.side === 'old' ? ' (old)' : '';
                  const label = `Comment on line ${anchor.line}${sideSuffix}`;
                  const showSlot = active || (showComments && hasComments);
                  return (
                    <Fragment key={lineIndex}>
                      <div
                        className={`diff-line diff-line-${line.kind}${
                          hasComments ? ' has-review-comments' : ''
                        }${active ? ' is-comment-target' : ''}`}
                        data-review-anchor={anchor.key}
                        data-review-anchor-side={anchor.side}
                        data-review-anchor-line={anchor.line}
                      >
                        <button
                          type="button"
                          className={`review-line-comment-button${
                            hasComments ? ' has-comments' : ''
                          }${active ? ' is-active' : ''}`}
                          data-review-comment-button={anchor.key}
                          aria-label={
                            hasComments
                              ? `${label} — ${reviewCommentCountLabel(count)}`
                              : label
                          }
                          title={
                            hasComments
                              ? `${reviewCommentCountLabel(count)} on this line — add another`
                              : `Add a comment on line ${anchor.line}`
                          }
                          onClick={() => onCommentClick(anchor)}
                        >
                          {hasComments ? (
                            <MessageSquare size={10} strokeWidth={2} aria-hidden="true" />
                          ) : (
                            <MessageSquarePlus size={11} strokeWidth={1.9} aria-hidden="true" />
                          )}
                          {hasComments && (
                            <span
                              className="review-line-comment-count tabular"
                              data-review-comment-count={count}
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
                        <span className="diff-text">{line.text.length > 0 ? line.text : ' '}</span>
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
                          {renderCommentSlot?.(anchor, lineComments)}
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
