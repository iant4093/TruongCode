// Unified-diff presentation for the inspector drawer. The runtime's unified
// string is parsed by `lib/diff.ts`; add/remove rows use tints derived from the
// template ok/danger tokens, and long lines scroll horizontally inside the
// drawer instead of overflowing it.
import { Fragment, useMemo } from 'react';
import type { FC } from 'react';
import { FileText } from 'lucide-react';
import {
  diffFileKind,
  diffFileLabel,
  parseUnifiedDiff,
  type DiffLineKind,
} from '../lib/diff';
import { diffFileHeading, diffLineLabel, numberedHunks } from '../lib/diffAccessibility';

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

const DiffViewImpl: FC<{ diff: string; hideFileHeader?: boolean }> = ({
  diff,
  hideFileHeader = false,
}) => {
  const files = useMemo(() => parseUnifiedDiff(diff), [diff]);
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
              <div className="diff-hunk" key={`${hunk.header}:${hunkIndex}`}>
                <div className="diff-hunk-head mono">
                  <span aria-hidden="true">{hunk.header}</span>
                </div>
                <div className="diff-lines" role="group" aria-label={hunk.header}>
                  {hunk.lines.map((line, lineIndex) => (
                    <Fragment key={lineIndex}>
                      <div
                        className={`diff-line diff-line-${line.kind}`}
                        role="group"
                        aria-label={diffLineLabel(line, numbered.has(hunk))}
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
                        <span className="diff-text">{line.text.length > 0 ? line.text : ' '}</span>
                      </div>
                      {line.noNewline && (
                        <div className="diff-nonl mono">\ No newline at end of file</div>
                      )}
                    </Fragment>
                  ))}
                </div>
              </div>
            ))}
          </section>
        );
      })}
    </div>
  );
};

export function DiffView({
  diff,
  hideFileHeader = false,
}: {
  diff: string;
  /** Omit the per-file heading (the Review pane already shows the path). */
  hideFileHeader?: boolean;
}) {
  return <DiffViewImpl diff={diff} hideFileHeader={hideFileHeader} />;
}
