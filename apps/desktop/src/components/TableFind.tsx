import { Fragment, memo, useLayoutEffect, useState, type RefObject } from 'react';
import type { FindOverlayRect } from '../lib/findDom';
import type { TableFindPosition } from '../lib/tableFind';
import { tableLayout } from '../lib/tableFindLayout';

// WebKit can report a zero-width match far outside the cell for very long
// unbroken text. Soft break opportunities bound the run without changing
// the copied characters or splitting a grapheme.
const RUN = 4096;
const LongCell = memo(function LongCell({ text }: { text: string }) {
  const nonAscii = /[^\x00-\x7f]/.test(text);
  if (nonAscii && typeof Intl.Segmenter !== 'function') return text;
  const segments = nonAscii ? new Intl.Segmenter().segment(text) : null;
  const parts = [];
  let start = 0;
  while (start < text.length) {
    const next = start + RUN;
    const cluster = segments?.containing(next);
    const end = cluster ? (cluster.index > start ? cluster.index : start + cluster.segment.length) : next;
    parts.push(<Fragment key={start}>{start > 0 && <wbr />}{text.slice(start, end)}</Fragment>);
    start = end;
  }
  return parts;
});

export function tableText(text: string) {
  return text.length <= RUN ? text : <LongCell text={text} />;
}

// Up to 25,000 selectable cells. Stepping through search
// results must not re-render the cells or replace a selection.
export const TableBody = memo(function TableBody({ rows, indices, columnCount }: {
  rows: readonly (readonly string[])[];
  indices: readonly number[];
  columnCount: number;
}) {
  const columns = Array.from({ length: columnCount }, (_, column) => column);
  return (
    <tbody>
      {indices.map((source) => (
        <tr key={source}>
          {columns.map((column) => <td key={column}>{tableText(rows[source + 1][column] ?? '')}</td>)}
        </tr>
      ))}
    </tbody>
  );
});

export function TableHighlights({ viewport, find, offset = 0 }: {
  viewport: RefObject<HTMLDivElement | null>;
  find: TableFindPosition | null;
  offset?: number;
}) {
  const [rects, setRects] = useState<FindOverlayRect[]>([]);
  useLayoutEffect(() => {
    const region = viewport.current;
    return () => { region?.removeAttribute('data-scroll-header'); };
  }, [viewport]);
  useLayoutEffect(() => {
    const region = viewport.current;
    const table = region?.firstElementChild;
    if (!region || !(table instanceof HTMLTableElement)) return;
    let frame = 0;
    const measure = (reveal: boolean) => {
      const next = tableLayout(region, table, find, reveal, offset);
      if (find) setRects(next);
    };
    const schedule = () => {
      if (!frame) frame = requestAnimationFrame(() => {
        frame = 0;
        if (viewport.current === region) measure(false);
      });
    };
    measure(true);
    if (find) region.addEventListener('scroll', schedule);
    const observer = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(schedule);
    observer?.observe(region);
    observer?.observe(table);
    if (table.tHead) observer?.observe(table.tHead);
    return () => {
      region.removeEventListener('scroll', schedule);
      observer?.disconnect();
      if (frame) cancelAnimationFrame(frame);
    };
  }, [viewport, find, offset]);
  if (!find) return null;
  return (
    <div className="file-find-highlights" aria-hidden="true">
      {rects.map(({ index, left, top, width, height }, part) => (
        <span key={part} className={'find-match' + (find.current === index ? ' is-current' : '')}
          data-file-match={index} style={{ left, top, width, height }} />
      ))}
    </div>
  );
}
