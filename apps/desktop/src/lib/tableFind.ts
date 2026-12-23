import type { FileFindPosition } from './fileSearch';
import type { TableRowSelection } from './tableTools';

export interface TableFindScope {
  rows: readonly (readonly string[])[];
  selection: TableRowSelection;
  partial: boolean;
}

/** Row zero is the header. Each rendered cell is an independent search
 * unit, including embedded newlines. Never join across a column or include
 * hidden rows, source delimiters, sort labels or generated notices. */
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
  return { lines, cells, firstBody };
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
  const row = cell.row ? 'Visible row ' + cell.row : 'Header';
  const coordinate = (cell.row ? 'R' + cell.row : 'Header') + ' · C' + (cell.column + 1);
  return { index, ...position, coordinate, label: row + ', column ' + (cell.column + 1) };
}
