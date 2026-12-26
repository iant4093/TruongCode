import type { ReviewFile } from '../contract';
import { validTabPath } from './fileTabs';

interface Path {
  file: ReviewFile;
  parts: string[];
}

function safe(path: string) {
  return validTabPath(path) && !/[\p{Cc}\p{Bidi_Control}]/u.test(path);
}

// Directories before files, ordered by segment. Keep the exact original
// spelling and object identity, even for case or normalization differences.
function order(a: Path, b: Path) {
  for (let depth = 0; ; depth++) {
    const leaf = depth === a.parts.length - 1;
    if (leaf !== (depth === b.parts.length - 1)) return leaf ? 1 : -1;
    if (a.parts[depth] !== b.parts[depth]) return a.parts[depth] < b.parts[depth] ? -1 : 1;
    if (leaf) return 0;
  }
}

/** A view over the bounded review response. Never infer a filesystem
 * entry, read a directory, or pick a winner for a duplicate file. */
export function folderOrder(files: readonly ReviewFile[]): readonly ReviewFile[] | null {
  if (files.length < 2 || files.length > 200) return null;
  const seen = new Set<string>();
  const paths: Path[] = [];
  let nested = false;
  for (const file of files) {
    const path = file.path;
    if (!safe(path) || (file.old_path != null && !safe(file.old_path)) || seen.has(path)) return null;
    seen.add(path);
    const parts = path.split('/');
    if (parts.length > 1) nested = true;
    paths.push({ file, parts });
  }
  return nested ? paths.sort(order).map(item => item.file) : null;
}

export interface ReviewEntry {
  key: string;
  path: string;
  label: string;
  file: ReviewFile | null;
  parent: string | null;
  count: number;
  expanded: boolean;
  level: number;
  position: number;
  size: number;
}

/** Input is a filtered subsequence of folderOrder. Compress every run of
 * single-child directories, so a long path never causes one recursive
 * call per slash. The number of branching points is bounded by the number
 * of returned files. A removed file and an added folder may share a name. */
export function folderRows(files: readonly ReviewFile[], closed: ReadonlySet<string>): ReviewEntry[] {
  const paths = files.map(file => file.path.split('/'));
  const rows: ReviewEntry[] = [];
  function append(start: number, end: number, depth: number, parent: string | null, level: number) {
    const siblings: ReviewEntry[] = [];
    for (let i = start; i < end;) {
      const parts = paths[i];
      const file = depth === parts.length - 1 ? files[i] : null;
      let after = i + 1;
      let stop = depth + 1;
      if (!file) {
        while (after < end && paths[after].length > stop && paths[after][depth] === parts[depth]) after++;
        const last = paths[after - 1];
        while (stop < parts.length - 1 && stop < last.length - 1 && parts[stop] === last[stop]) stop++;
      }
      const path = file ? file.path : parts.slice(0, stop).join('/');
      const key = (file ? 'file:' : 'folder:') + path;
      const entry = {
        key, path, file, parent, label: parts.slice(depth, stop).join('/'), level,
        count: after - i, expanded: !file && !closed.has(path), position: siblings.length + 1, size: 0,
      };
      rows.push(entry);
      siblings.push(entry);
      if (entry.expanded) append(i, after, stop, key, level + 1);
      i = after;
    }
    for (const entry of siblings) entry.size = siblings.length;
  }
  append(0, files.length, 0, null, 1);
  return rows;
}

export function revealFolders(closed: ReadonlySet<string>, path: string) {
  if (!closed.size) return closed;
  const kept = new Set([...closed].filter(dir => !path.startsWith(dir + '/')));
  return kept.size === closed.size ? closed : kept;
}
