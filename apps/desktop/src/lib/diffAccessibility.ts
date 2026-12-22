import { diffFileKind, diffFileLabel, type DiffFile, type DiffHunk, type DiffHunkLine } from './diff';

export function diffFileHeading(file: DiffFile, index: number): string {
  const name = file.newPath || file.oldPath
    ? `${diffFileLabel(file)}, ${diffFileKind(file)}`
    : `File ${index + 1}`;
  const added = file.additions === 1 ? '1 addition' : `${file.additions} additions`;
  const removed = file.deletions === 1 ? '1 deletion' : `${file.deletions} deletions`;
  return [name, added, removed].join(', ');
}

// A truncated or malformed diff is still useful to read. Announce the change
// type alone if the two sides cannot be reconciled with their header.
function validSide(start: number, count: number): boolean {
  return Number.isInteger(start) && start >= (count ? 1 : 0) && start <= 0xffff_ffff &&
    Number.isInteger(count) && count >= 0 && start + count - 1 <= 0xffff_ffff;
}

export function numberedHunks(files: DiffFile[]): ReadonlySet<DiffHunk> {
  const valid = new Set<DiffHunk>();
  for (const file of files) {
    for (const hunk of file.hunks) {
      const { oldStart, oldCount, newStart, newCount, lines } = hunk;
      if (!validSide(oldStart, oldCount) || !validSide(newStart, newCount)) continue;
      let old = oldStart;
      let next = newStart;
      const ordered = lines.every((line) =>
        (line.kind === 'add' ? line.oldLine === null : line.oldLine === old++) &&
        (line.kind === 'remove' ? line.newLine === null : line.newLine === next++));
      if (ordered && old === oldStart + oldCount && next === newStart + newCount) valid.add(hunk);
    }
  }
  return valid;
}

/** Code stays in its selectable text node so it is spoken only once. */
export function diffLineLabel(line: DiffHunkLine, numbered: boolean, split = false): string {
  const { kind, oldLine, newLine, text } = line;
  let label: string;
  if (kind === 'add') {
    label = numbered ? `Added line ${newLine}` : 'Added line';
  } else if (kind === 'remove') {
    label = numbered ? `Removed old line ${oldLine}` : 'Removed old line';
  } else if (numbered && (split || oldLine !== newLine)) {
    label = `Context old line ${oldLine}, new line ${newLine}`;
  } else {
    label = numbered ? `Context line ${newLine}` : 'Context line';
  }
  if (!text) return `${label}, blank`;
  return text.trim() ? label : `${label}, whitespace only`;
}
