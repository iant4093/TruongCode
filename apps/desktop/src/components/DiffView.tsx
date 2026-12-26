// Unified-diff presentation for the inspector drawer. The runtime's unified
// string is parsed by `lib/diff.ts`; add/remove rows use tints derived from the
// template ok/danger tokens, and long lines scroll horizontally inside the
// drawer instead of overflowing it.
import { Fragment, memo, useMemo, type ReactNode } from 'react';
import { FileText } from 'lucide-react';
import {
  diffFileKind,
  diffFileLabel,
  parseUnifiedDiff,
  type DiffHunk,
  type DiffLineKind,
} from '../lib/diff';
import { diffFileHeading, diffLineLabel, numberedHunks } from '../lib/diffAccessibility';
import type { ReviewFindMark, ReviewFindMarks } from '../lib/reviewFind';
import { reviewHighlightKey } from '../lib/reviewHighlight';
import type { InspectorPatch } from '../lib/inspectorDiff';

const SIGN: Record<DiffLineKind, string> = {
  context: ' ',
  add: '+',
  remove: '-',
};

const KIND_TONE: Record<'created' | 'deleted' | 'modified', string> = {
  created: 'badge badge-ok',
  deleted: 'badge badge-danger',
  modified: 'badge',
};

export const DiffView = memo(function DiffView({
  diff,
  hideFileHeader = false,
  patch,
  findMarks,
}: {
  diff: string;
  /** Omit the per-file heading (the Review pane already shows the path). */
  hideFileHeader?: boolean;
  patch?: InspectorPatch | null;
  findMarks?: ReviewFindMarks;
}) {
  const verified = patch?.diff === diff && patch.current() ? patch : null;
  const files = useMemo(() => verified?.files ?? parseUnifiedDiff(diff), [diff, verified]);
  const numbered = useMemo(() => numberedHunks(files), [files]);

  if (files.length === 0) {
    return (
      <pre className="diff-raw mono" aria-label="Raw diff">
        {diff}
      </pre>
    );
  }

  return (
    <div className="diff-view" role="group" aria-label="Unified diff">
      {files.map((file, fileIndex) => {
        const kind = diffFileKind(file);
        const label = diffFileLabel(file);
        return (
          <section className="diff-file" key={`${label}:${fileIndex}`}>
            {!hideFileHeader && (
              <div className="diff-file-head" role="heading" aria-level={4}
                data-inspector-file={verified ? fileIndex : undefined} tabIndex={verified ? -1 : undefined}
                aria-label={diffFileHeading(file, fileIndex)}>
                <span className="diff-path-row" aria-hidden="true">
                  <FileText size={13} aria-hidden="true" />
                  <span className="mono diff-path" title={label}>
                    {label}
                  </span>
                </span>
                <span className="diff-file-stats" aria-hidden="true">
                  <span className={KIND_TONE[kind]}>{kind}</span>
                  <span className="diff-stat-add tabular">+{file.additions}</span>
                  <span className="diff-stat-del tabular">−{file.deletions}</span>
                </span>
              </div>
            )}
            {file.hunks.map((hunk, hunkIndex) => (
              <DiffHunkView key={`${hunk.header}:${hunkIndex}`} hunk={hunk} numbered={numbered.has(hunk)}
                marks={findMarks} markKey={line => reviewHighlightKey(fileIndex, hunkIndex, line)} />
            ))}
          </section>
        );
      })}
    </div>
  );
});

// Walk each line once, slicing only at rendered token / word boundaries.
// A single occurrence can cross several spans. Never change the characters
// used by selection, copying, comment anchors or quoting.
export function markText(marks?: readonly ReviewFindMark[]) {
  let offset = 0;
  let index = 0;
  return (text: string): ReactNode => {
    if (!marks?.length) return text;
    const start = offset;
    offset += text.length;
    let cursor = 0;
    const parts: ReactNode[] = [];
    while (index < marks.length) {
      const hit = marks[index]!;
      if (hit.start >= offset) break;
      const from = Math.max(0, hit.start - start);
      const to = Math.min(text.length, hit.end - start);
      if (cursor < from) parts.push(text.slice(cursor, from));
      parts.push(<mark key={index} className="review-find-match"
        data-review-current={hit.current || undefined}>{text.slice(from, to)}</mark>);
      cursor = to;
      if (hit.end > offset) break;
      index++;
    }
    if (!parts.length) return text;
    if (cursor < text.length) parts.push(text.slice(cursor));
    return parts;
  };
}

export function DiffHunkView({ hunk, numbered, marks, markKey = String }: {
  hunk: DiffHunk;
  numbered: boolean;
  marks?: ReviewFindMarks;
  markKey?: (line: number) => string;
}) {
  return (
    <div className="diff-hunk">
      <div className="diff-hunk-head mono">
        <span aria-hidden="true">{hunk.header}</span>
      </div>
      <div className="diff-lines" role="group" aria-label={hunk.header}>
        {hunk.lines.map((line, lineIndex) => (
          <Fragment key={lineIndex}>
            <div
              className={`diff-line diff-line-${line.kind}`}
              role="group"
              aria-label={diffLineLabel(line, numbered)}
            >
              <span className="diff-ln" aria-hidden="true">
                {line.oldLine ?? ''}
              </span>
              <span className="diff-ln" aria-hidden="true">
                {line.newLine ?? ''}
              </span>
              <span className="diff-sign" aria-hidden="true">
                {SIGN[line.kind]}
              </span>
              <span className="diff-text">
                {marks ? markText(marks.get(markKey(lineIndex)))(line.text || ' ') : line.text || ' '}
              </span>
            </div>
            {line.noNewline && (
              <div className="diff-nonl mono">\ No newline at end of file</div>
            )}
          </Fragment>
        ))}
      </div>
    </div>
  );
}
