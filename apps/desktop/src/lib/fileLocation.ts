/** A one-based UTF-16 point in a local file. Parse the original spelling
 * before decoding the path. Never fall back to a line-only parse of a bad
 * point: its final number is a column, not a line. */
export function filePoint(text: string): { index: number; line: number; column: number } | null | undefined {
  const match = /(?::(\d+):(\d+)|#L(\d+)C(\d+))$/.exec(text);
  if (!match) return undefined;
  const line = Number(match[1] ?? match[3]);
  const column = Number(match[2] ?? match[4]);
  if (line < 1 || column < 1 || line > 0xffff_ffff || column > 0xffff_ffff) return null;
  return { index: match.index, line, column };
}
