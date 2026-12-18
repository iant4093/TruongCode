// T119 CSV/TSV table inspection: pure, frontend-only sort/filter helpers.
//
// The T59 parser still owns parsing and the 500-row × 50-column cap; everything
// here works on the already-parsed `string[][]` body rows (the first row is the
// header and is never sorted, filtered or matched). Sorting and filtering are
// client-side and never re-read the file, so rows/columns beyond the parser
// caps are invisible to these tools by construction.
//
// Rules (documented in README):
//  * Sort: clicking a header cycles ascending → descending → original order.
//    A cell is numeric only when its trimmed text is a plain decimal number
//    (optional sign, fraction and exponent; no %, currency, grouping or hex).
//    Numbers sort together by value; text compares with a
//    case-insensitive `localeCompare` (`numeric: true`, so `item2` < `item10`).
//    Empty/whitespace-only/missing cells always sort last, in both directions;
//    equal cells keep their original body-row order (stable, index tiebreak).
//  * Filter: whitespace-separated tokens, ANDed; each token must be a
//    case-insensitive substring of at least one cell in the row. A trimmed
//    empty query matches every row. Only body rows are searched (never the
//    header).
//  * Combined: filter first, then sort the matching rows.
//  * State: keyed by workspace path. Refresh keeps sort/filter while the table
//    is valid and non-empty; a sort column that no longer exists is cleared
//    (the filter stays), and malformed/empty snapshots reset both. Preview↔
//    Source keeps state because the FileViewer stays mounted; file switch,
//    close/reopen and error/retry reset it.
import type { ParsedTable } from './filePreview';

export type TableSortDirection = 'asc' | 'desc';
/** `aria-sort` values for a column header. */
export type TableAriaSort = 'ascending' | 'descending' | 'none';

export interface TableSortState {
  /** Zero-based rendered column index (columns are unique by index, not name). */
  column: number;
  direction: TableSortDirection;
}

export interface TableToolsState {
  /** Workspace-relative path this state belongs to; a different path resets. */
  path: string;
  sort: TableSortState | null;
  filter: string;
}

/** The slice of the current table snapshot that reconciliation needs. */
export interface TableToolsSnapshot {
  path: string;
  malformed: boolean;
  empty: boolean;
  /** Number of rendered columns (widest row, header included). */
  columnCount: number;
}

/** The rows to render for the current sort/filter state. */
export interface TableRowSelection {
  /** Original body-row indices after filtering, then sorting. */
  indices: number[];
  /** Number of parsed body rows (bounded by the T59 row cap). */
  totalRows: number;
  /** Number of body rows matching the filter (before sorting). */
  matchedRows: number;
  /** Trimmed filter text; empty when no filter is active. */
  normalizedFilter: string;
  /** Lower-cased, whitespace-split AND tokens for the active filter. */
  tokens: string[];
  /** True when the trimmed filter is non-empty. */
  filterActive: boolean;
  /** True when a filter is active and no body row matches it. */
  noMatches: boolean;
  /** Sort that was actually applied (defensively null for a missing column). */
  sort: TableSortState | null;
}

export const TABLE_FILTER_PLACEHOLDER = 'Filter rows…';

/** Plain decimal numbers only (sign, fraction and exponent allowed). */
const NUMERIC_CELL = /^[+-]?(?:(?:\d+\.?\d*)|(?:\.\d+))(?:[eE][+-]?\d+)?$/;

/** A fresh, unsorted and unfiltered state for one workspace path. */
export function emptyTableTools(path = ''): TableToolsState {
  return { path, sort: null, filter: '' };
}

/** Widest row of the parsed table (header included); 0 when there are no rows. */
export function tableColumnCount(table: Pick<ParsedTable, 'rows'>): number {
  return table.rows.reduce((widest, row) => Math.max(widest, row.length), 0);
}

/** Human label for a column: its trimmed header or `Column N` when blank. */
export function tableColumnLabel(header: readonly string[], column: number): string {
  const name = (header[column] ?? '').trim();
  return name.length > 0 ? name : `Column ${column + 1}`;
}

/**
 * Parse a cell as a plain decimal number; `null` for empty, non-numeric or
 * non-finite values (so `Infinity`, `1e999`, `10%`, `1,000`, `$5` and `0x10`
 * all stay strings).
 */
export function parseTableNumber(cell: string): number | null {
  const trimmed = cell.trim();
  if (trimmed.length === 0 || !NUMERIC_CELL.test(trimmed)) return null;
  const value = Number(trimmed);
  return Number.isFinite(value) ? value : null;
}

/**
 * Numbers form one ordered group, followed by text with numeric collation.
 * A shared ordering avoids cycles such as 2e2 > 20 > 10a > 2e2. Empty handling
 * (always last) lives in `sortTableRowIndices`.
 */
const cellCollator = new Intl.Collator('en', { numeric: true, sensitivity: 'accent' });

export function compareTableCells(left: string, right: string): number {
  const trimmedLeft = left.trim();
  const trimmedRight = right.trim();
  const leftNumber = parseTableNumber(trimmedLeft);
  const rightNumber = parseTableNumber(trimmedRight);
  if (leftNumber !== null && rightNumber !== null) {
    return leftNumber < rightNumber ? -1 : leftNumber > rightNumber ? 1 : 0;
  }
  if (leftNumber !== null) return -1;
  if (rightNumber !== null) return 1;
  return cellCollator.compare(trimmedLeft, trimmedRight);
}

/**
 * Header click cycle: unsorted/other column → ascending, ascending → descending,
 * descending → original order. Non-column input leaves the state unchanged.
 */
export function nextTableSort(
  current: TableSortState | null,
  column: number,
): TableSortState | null {
  if (!Number.isInteger(column) || column < 0) return current;
  if (current === null || current.column !== column) {
    return { column, direction: 'asc' };
  }
  return current.direction === 'asc' ? { column, direction: 'desc' } : null;
}

/** `aria-sort` for one header cell: only the sorted column is ascending/descending. */
export function tableAriaSort(sort: TableSortState | null, column: number): TableAriaSort {
  if (sort === null || sort.column !== column) return 'none';
  return sort.direction === 'asc' ? 'ascending' : 'descending';
}

/** Accessible name for a header sort button (`Sort by Name`, `Sort by Column 2`). */
export function tableSortButtonLabel(header: readonly string[], column: number): string {
  return `Sort by ${tableColumnLabel(header, column)}`;
}

/** Tooltip describing what the next header click will do. */
export function tableSortButtonTitle(
  header: readonly string[],
  column: number,
  sort: TableSortState | null,
): string {
  const label = tableColumnLabel(header, column);
  if (sort === null || sort.column !== column) return `Sort by ${label} (ascending)`;
  if (sort.direction === 'asc') return `Sort by ${label} (descending)`;
  return `Restore original row order (${label})`;
}

/** Trimmed, lower-cased AND tokens for a filter query; `[]` for blank input. */
export function tableFilterTokens(filter: string): string[] {
  const trimmed = filter.trim();
  if (trimmed.length === 0) return [];
  return trimmed.toLowerCase().split(/\s+/);
}

/**
 * True when every token is a case-insensitive substring of at least one cell
 * (tokens may match different cells). No tokens → every row matches.
 */
export function rowMatchesTableFilter(row: readonly string[], tokens: readonly string[]): boolean {
  if (tokens.length === 0) return true;
  const cells = row.map((cell) => cell.toLowerCase());
  return tokens.every((token) => cells.some((cell) => cell.includes(token)));
}

/** Original body-row indices matching a filter, in original order. */
export function filterTableRowIndices(
  bodyRows: readonly (readonly string[])[],
  filter: string,
): number[] {
  const tokens = tableFilterTokens(filter);
  const indices: number[] = [];
  bodyRows.forEach((row, index) => {
    if (rowMatchesTableFilter(row, tokens)) indices.push(index);
  });
  return indices;
}

/**
 * Sort body rows by one column, returning original body-row indices.
 * Stable (original index breaks ties); empty/missing cells always last in both
 * directions; a missing/out-of-range column is a no-op (original order).
 */
export function sortTableRowIndices(
  bodyRows: readonly (readonly string[])[],
  sort: TableSortState | null,
): number[] {
  const indices = bodyRows.map((_, index) => index);
  if (sort === null || !Number.isInteger(sort.column) || sort.column < 0) return indices;
  return sortRowIndices(bodyRows, indices, sort);
}

/** Sort a subset of body-row indices (used for filter-then-sort) in place. */
function sortRowIndices(
  bodyRows: readonly (readonly string[])[],
  indices: number[],
  sort: TableSortState,
): number[] {
  const direction = sort.direction === 'desc' ? -1 : 1;
  return indices.sort((leftIndex, rightIndex) => {
    const left = bodyRows[leftIndex]?.[sort.column] ?? '';
    const right = bodyRows[rightIndex]?.[sort.column] ?? '';
    const leftEmpty = left.trim().length === 0;
    const rightEmpty = right.trim().length === 0;
    if (leftEmpty || rightEmpty) {
      // Empty cells sort last regardless of direction; both empty keeps order.
      if (leftEmpty && rightEmpty) return leftIndex - rightIndex;
      return leftEmpty ? 1 : -1;
    }
    const compared = compareTableCells(left, right) * direction;
    return compared !== 0 ? compared : leftIndex - rightIndex;
  });
}

/**
 * Apply the full table query: filter body rows, then sort the matches. The
 * header row is passed separately by the caller and never participates.
 */
export function selectTableRows(
  bodyRows: readonly (readonly string[])[],
  state: Pick<TableToolsState, 'sort' | 'filter'>,
  columnCount: number,
): TableRowSelection {
  const normalizedFilter = state.filter.trim();
  const tokens = tableFilterTokens(state.filter);
  const filterActive = normalizedFilter.length > 0;
  const matchedRows: number[] = [];
  bodyRows.forEach((row, index) => {
    if (rowMatchesTableFilter(row, tokens)) matchedRows.push(index);
  });
  const sortApplied =
    state.sort !== null &&
    Number.isInteger(state.sort.column) &&
    state.sort.column >= 0 &&
    state.sort.column < columnCount
      ? state.sort
      : null;
  // Filter first, then sort only the matching rows (stable on original index).
  const indices =
    sortApplied === null ? matchedRows : sortRowIndices(bodyRows, matchedRows, sortApplied);
  return {
    indices,
    totalRows: bodyRows.length,
    matchedRows: matchedRows.length,
    normalizedFilter,
    tokens,
    filterActive,
    noMatches: filterActive && matchedRows.length === 0,
    sort: sortApplied,
  };
}

/** `Showing 12 of 500 rows` (matched body rows of parsed, capped body rows). */
export function tableRowCountLabel(
  selection: Pick<TableRowSelection, 'matchedRows' | 'totalRows'>,
): string {
  return `Showing ${selection.matchedRows} of ${selection.totalRows} rows`;
}

/** Empty-filtered copy: `No rows match “query”` (curly quotes as in the UI). */
export function tableNoMatchesLabel(filter: string): string {
  return `No rows match \u201C${filter.trim()}\u201D`;
}

/**
 * Reconcile stored sort/filter with the latest parsed table snapshot.
 *
 *  * a different path → fresh state;
 *  * malformed or empty table → both sort and filter reset;
 *  * a sort column that no longer exists → sort cleared, filter kept;
 *  * otherwise the same state reference is returned (retain on refresh).
 *
 * Returns the same `state` reference when nothing changes so a React effect
 * can persist resets without looping.
 */
export function reconcileTableTools(
  state: TableToolsState,
  snapshot: TableToolsSnapshot,
): TableToolsState {
  if (state.path !== snapshot.path) return emptyTableTools(snapshot.path);
  if (snapshot.malformed || snapshot.empty) {
    if (state.sort === null && state.filter === '') return state;
    return emptyTableTools(snapshot.path);
  }
  if (
    state.sort !== null &&
    (!Number.isInteger(state.sort.column) ||
      state.sort.column < 0 ||
      state.sort.column >= snapshot.columnCount)
  ) {
    return { ...state, sort: null };
  }
  return state;
}
