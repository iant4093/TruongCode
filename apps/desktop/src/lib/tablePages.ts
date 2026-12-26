import { MAX_TABLE_COLUMNS, MAX_TABLE_ROWS } from './filePreview';

const cellBudget = MAX_TABLE_ROWS * MAX_TABLE_COLUMNS;

/** The repeated header also consumes one full row of the DOM budget. */
export function tablePage(total: number, columns: number, requested: number) {
  const size = Math.max(1, Math.floor(cellBudget / Math.max(1, columns)) - 1);
  const count = Math.max(1, Math.ceil(total / size));
  const index = Number.isInteger(requested) ? Math.max(0, Math.min(count - 1, requested)) : 0;
  const offset = index * size;
  const end = Math.min(total, offset + size);
  return { index, count, size, offset, end, total };
}
export type TablePage = ReturnType<typeof tablePage>;

/** Convert a one-based row in the filtered/sorted results into its DOM row.
 * Row zero is the header on every page. A previous page's last row can
 * never alias the current header. */
export function localTableRow(row: number, offset: number, length: number) {
  if (row === 0) return 0;
  return Number.isInteger(row) && row > offset && row <= offset + length ? row - offset : null;
}
