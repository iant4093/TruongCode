import { useLayoutEffect, useMemo, useState, type KeyboardEvent } from 'react';
import { ChevronLeft, ChevronRight } from 'lucide-react';
import type { TableFindPosition, TableFindScope } from '../lib/tableFind';
import { localTableRow, tablePage, type TablePage } from '../lib/tablePages';

type Choice = { owner: symbol; index: number; match: symbol };

export function useTablePages(view: TableFindScope | null, columns: number, match: TableFindPosition | null) {
  const owner = useMemo(() => Symbol(), [view]);
  const cursor = useMemo(() => Symbol(), [match]);
  const [choice, setChoice] = useState<Choice>();
  const current = choice?.owner === owner ? choice : undefined;
  const total = view?.selection.indices.length ?? 0;
  const prior = tablePage(total, columns, current?.index ?? 0);
  const hit = match?.hits.at(match.current);
  const row = hit && match?.index.cells[hit.line - 1]?.row;
  // A new Find command owns its destination. A manual page change keeps
  // the current search and its highlights, without snapping back.
  const page = row && current?.match !== cursor
    ? tablePage(total, columns, Math.floor((row - 1) / prior.size)) : prior;
  const { index, offset, end } = page;
  useLayoutEffect(() => {
    if (index !== prior.index) setChoice({ owner, match: cursor, index });
  }, [owner, cursor, index, prior.index]);

  // Keep the original row IDs and the same array while stepping through
  // matches on one page. This keeps selection and cell menu identity intact.
  const indices = useMemo(() => {
    const all = view?.selection.indices ?? [];
    return offset === 0 && end === all.length ? all : all.slice(offset, end);
  }, [view, offset, end]);
  const active = row != null && localTableRow(row, offset, indices.length) !== null ? match : null;
  return {
    page, indices, active,
    choose: (next: number) => setChoice({ owner, index: next, match: cursor }),
  };
}

export function TablePages({ page, filtered, columns, onPage }: {
  page: TablePage;
  filtered: boolean;
  columns: number;
  onPage: (index: number) => void;
}) {
  const { index, count, offset, end, total } = page;
  const label = 'Rows ' + (offset + 1) + '–' + end + ' of ' + total + (filtered ? ' matches' : '');
  const title = 'Page ' + (index + 1) + ' of ' + count + '. ' + label + ' in the current order, ' +
    columns + ' columns. Find searches all pages.';
  function key(event: KeyboardEvent<HTMLDivElement>) {
    if (event.defaultPrevented || event.altKey || event.metaKey || event.ctrlKey || event.shiftKey ||
        event.nativeEvent.isComposing || event.keyCode === 229) return;
    const next = event.key === 'Home' ? 0 : event.key === 'End' ? count - 1 :
      event.key === 'ArrowLeft' || event.key === 'PageUp' ? index - 1 :
      event.key === 'ArrowRight' || event.key === 'PageDown' ? index + 1 : undefined;
    if (next === undefined) return;
    event.preventDefault();
    event.stopPropagation();
    if (!event.repeat) onPage(next);
  }
  return <div className="table-pages" role="group" aria-label="Table pages" onKeyDown={key}
    aria-description="Use Left or Right Arrow to change pages, Home or End to jump to the first or last page.">
    <button className="icon-button" type="button" aria-label="Previous table page"
      aria-disabled={index === 0} onClick={() => onPage(index - 1)} title="Previous table page">
      <ChevronLeft size={14} aria-hidden />
    </button>
    <span className="file-preview-table-count" role="status" aria-live="polite" data-table-count
      aria-label={title} title={title}>{label}</span>
    <button className="icon-button" type="button" aria-label="Next table page"
      aria-disabled={index + 1 === count} onClick={() => onPage(index + 1)} title="Next table page">
      <ChevronRight size={14} aria-hidden />
    </button>
  </div>;
}
