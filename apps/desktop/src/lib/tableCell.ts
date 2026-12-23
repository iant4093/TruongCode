import type { TableFindScope } from './tableFind';

/** Row zero is the header. Use the same original-row indices as the
 * renderer, including after both filtering and sorting. */
export function tableCellValue(view: TableFindScope, row: number, column: number): string | null {
  if (view.selection.noMatches || !Number.isInteger(row) || row < 0 ||
      !Number.isInteger(column) || column < 0) return null;
  const source = row === 0 ? 0 : view.selection.indices[row - 1] + 1;
  return view.rows[source]?.[column] || null;
}

const LIMIT = 32 * 1024;
export function cellCopyPolicy(text: string) {
  if (text.length > LIMIT || new TextEncoder().encode(text).length > LIMIT) return 'large';
  if (!text || /[\p{Cc}\p{Cs}\p{Bidi_Control}]/u.test(text.replace(/[\t\n]/g, ''))) return 'invalid';
  // Another application may split the paste into new rows or columns.
  // Check compatibility forms and ignored prefixes for the warning only.
  // The clipboard always receives the original decoded cell, unchanged.
  const probe = text.normalize('NFKC');
  return /(?:^|[\t\n,;|\u2028\u2029])[\p{Zs}\p{Default_Ignorable_Code_Point}"']*[=+@−-]/u.test(probe)
    ? 'confirm' : 'copy';
}
