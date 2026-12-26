import type { FileFindPosition } from './fileSearch';
import type { TableRowSelection } from './tableTools';
import { tablePage } from './tablePages';

export interface TableFindScope {
  rows: readonly (readonly string[])[];
  selection: TableRowSelection;
  partial: boolean;
}

/** All pages in the current sort/filter order. Row zero is the header.
 * Keep decoded cells independent, without source delimiters or notices. */
export function indexTable({ rows, selection }: TableFindScope) {
  const lines: string[] = [];
  const cells: { row: number; column: number }[] = [];
  function visit(row: number, values: readonly string[]) {
    values.forEach((text, column) => {
      if (!text) return;
      lines.push(text);
      cells.push({ row, column });
    });
  }
  if (!selection.noMatches && rows.length) visit(0, rows[0]);
  const firstBody = lines.length + 1;
  selection.indices.forEach((source, i) => visit(i + 1, rows[source + 1]));
  const columns = rows.reduce((width, row) => Math.max(width, row.length), 0);
  const page = tablePage(selection.indices.length, columns, 0);
  return { lines, cells, firstBody, pageSize: page.count > 1 ? page.size : null };
}

export type TableIndex = ReturnType<typeof indexTable>;
export interface TableFindPosition extends FileFindPosition {
  index: TableIndex;
  label: string;
  coordinate: string;
}

export function tablePosition(index: TableIndex, position: FileFindPosition): TableFindPosition | null {
  const hit = position.hits.at(position.current);
  const cell = hit && index.cells[hit.line - 1];
  if (!cell) return null;
  const row = cell.row === 0 ? 'Header' : index.pageSize
    ? 'Page ' + (Math.floor((cell.row - 1) / index.pageSize) + 1) + ', row ' + cell.row : 'Visible row ' + cell.row;
  const coordinate = (cell.row ? 'R' + cell.row : 'Header') + ' · C' + (cell.column + 1);
  return { index, ...position, coordinate, label: row + ', column ' + (cell.column + 1) };
}
