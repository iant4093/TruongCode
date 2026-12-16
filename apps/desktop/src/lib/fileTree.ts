// T32 workspace Files tree model: pure, deterministic helpers for building a
// hierarchical tree from the bounded backend file list (`list_workspace_tree`),
// flattening it to visible rows, expand/collapse state, active-row selection
// and keyboard navigation (↑/↓/←/→/Home/End/Enter/Space). No React/DOM/Tauri
// here so every rule is unit-testable.

/** One node in the workspace file tree. Directories sort before files. */
export interface FileTreeNode {
  name: string;
  /** Workspace-relative path with `/` separators. */
  path: string;
  kind: 'directory' | 'file';
  children: FileTreeNode[];
}

/** One visible row after applying the expanded-directory set. */
export interface FileTreeRow {
  path: string;
  name: string;
  kind: 'directory' | 'file';
  /** 0 for top-level entries. */
  depth: number;
  /** True for a directory whose children are currently shown. */
  expanded: boolean;
  /** True for a directory that has at least one child. */
  hasChildren: boolean;
  /** Parent directory path, or null for a top-level entry. */
  parentPath: string | null;
}

/** Case-insensitive alphabetical compare with a deterministic raw tie-break. */
export function compareTreeNames(left: string, right: string): number {
  const lowerLeft = left.toLowerCase();
  const lowerRight = right.toLowerCase();
  if (lowerLeft !== lowerRight) return lowerLeft < lowerRight ? -1 : 1;
  if (left === right) return 0;
  return left < right ? -1 : 1;
}

interface MutableNode {
  name: string;
  path: string;
  kind: 'directory' | 'file';
  children: Map<string, MutableNode>;
}

function sortLevel(level: Map<string, MutableNode>): FileTreeNode[] {
  const nodes = [...level.values()].sort((left, right) => {
    if (left.kind !== right.kind) return left.kind === 'directory' ? -1 : 1;
    return compareTreeNames(left.name, right.name);
  });
  return nodes.map((node) => ({
    name: node.name,
    path: node.path,
    kind: node.kind,
    children: node.kind === 'directory' ? sortLevel(node.children) : [],
  }));
}

/**
 * Build a sorted directory tree from workspace-relative file paths. Directories
 * are implicit (the backend lists files only), sorted before files at every
 * level. Empty, absolute, backslash and `..` entries are ignored so a bad row
 * can never escape the workspace tree.
 */
export function buildFileTree(paths: readonly string[]): FileTreeNode[] {
  const root = new Map<string, MutableNode>();
  for (const raw of paths) {
    if (typeof raw !== 'string' || raw.length === 0) continue;
    if (raw.startsWith('/') || raw.startsWith('\\') || raw.includes('\\')) continue;
    const segments = raw.split('/').filter((segment) => segment.length > 0 && segment !== '.');
    if (segments.length === 0 || segments.some((segment) => segment === '..')) continue;
    let level = root;
    let prefix = '';
    for (let index = 0; index < segments.length; index += 1) {
      const segment = segments[index]!;
      const isFile = index === segments.length - 1;
      const path = prefix.length > 0 ? `${prefix}/${segment}` : segment;
      let node = level.get(segment);
      if (node === undefined) {
        node = {
          name: segment,
          path,
          kind: isFile ? 'file' : 'directory',
          children: new Map(),
        };
        level.set(segment, node);
      } else if (!isFile && node.kind === 'file') {
        // A path that is both a file and a directory prefix: keep the directory
        // view so its children stay reachable.
        node.kind = 'directory';
      }
      prefix = path;
      level = node.children;
    }
  }
  return sortLevel(root);
}

/**
 * Flatten the tree into visible rows: top-level entries plus the children of
 * every expanded directory (recursively). Collapsed directories hide their
 * subtree entirely.
 */
export function visibleTreeRows(
  nodes: readonly FileTreeNode[],
  expanded: ReadonlySet<string>,
): FileTreeRow[] {
  const rows: FileTreeRow[] = [];
  const visit = (level: readonly FileTreeNode[], depth: number, parentPath: string | null) => {
    for (const node of level) {
      const isDirectory = node.kind === 'directory';
      const isExpanded = isDirectory && expanded.has(node.path);
      rows.push({
        path: node.path,
        name: node.name,
        kind: node.kind,
        depth,
        expanded: isExpanded,
        hasChildren: isDirectory && node.children.length > 0,
        parentPath,
      });
      if (isExpanded) visit(node.children, depth + 1, node.path);
    }
  };
  visit(nodes, 0, null);
  return rows;
}

/** Ancestor directory paths of a file (`src/components/App.tsx` → `src`, `src/components`). */
export function ancestorDirectories(path: string): string[] {
  const segments = path.split('/').filter((segment) => segment.length > 0);
  const ancestors: string[] = [];
  for (let index = 0; index < segments.length - 1; index += 1) {
    ancestors.push(segments.slice(0, index + 1).join('/'));
  }
  return ancestors;
}

/** Toggle one directory in the expanded set, returning a new set. */
export function toggleExpanded(
  expanded: ReadonlySet<string>,
  path: string,
): ReadonlySet<string> {
  const next = new Set(expanded);
  if (next.has(path)) next.delete(path);
  else next.add(path);
  return next;
}

/**
 * Expand every ancestor directory of `filePath` so the file becomes visible.
 * Returns the same set when nothing changes (stable for React state).
 */
export function expandAncestors(
  expanded: ReadonlySet<string>,
  filePath: string,
): ReadonlySet<string> {
  const ancestors = ancestorDirectories(filePath);
  let next: Set<string> | null = null;
  for (const ancestor of ancestors) {
    if (expanded.has(ancestor)) continue;
    next ??= new Set(expanded);
    next.add(ancestor);
  }
  return next ?? expanded;
}

/**
 * Pick the row that should own focus/keyboard selection: the current active
 * row when it is still visible, otherwise the open viewer file, otherwise the
 * first visible row. Returns null for an empty tree.
 */
export function pickTreeFocus(
  rows: readonly FileTreeRow[],
  candidates: readonly (string | null | undefined)[],
): string | null {
  for (const candidate of candidates) {
    if (candidate && rows.some((row) => row.path === candidate)) return candidate;
  }
  return rows[0]?.path ?? null;
}

/** Keys the tree handles itself (everything else is left to the browser). */
export type FileTreeKey =
  | 'ArrowDown'
  | 'ArrowUp'
  | 'ArrowRight'
  | 'ArrowLeft'
  | 'Home'
  | 'End'
  | 'Enter'
  | ' ';

export interface FileTreeKeyResult {
  /** Row that should become the active/focused row. */
  focusPath?: string;
  /** Directory whose expanded state should be toggled. */
  togglePath?: string;
  /** File to open in the read-only viewer. */
  openPath?: string;
}

/**
 * Pure keyboard navigation for the Files tree.
 *
 * * ↑/↓ move to the previous/next visible row (no wrap; clamped at the ends).
 * * Home/End jump to the first/last visible row.
 * * → expands a collapsed directory (focus stays on it); on an expanded
 *   directory it moves to its first child.
 * * ← collapses an expanded directory; otherwise moves to the parent row.
 * * Enter/Space toggles a directory or opens a file.
 *
 * Returns null for keys the tree does not handle (or when there is no row to
 * act on), so the caller only calls `preventDefault` for handled keys.
 */
export function handleTreeKey(
  rows: readonly FileTreeRow[],
  currentPath: string | null,
  key: string,
  _expanded: ReadonlySet<string>,
): FileTreeKeyResult | null {
  if (rows.length === 0) return null;
  const index = currentPath === null ? -1 : rows.findIndex((row) => row.path === currentPath);

  if (key === 'Home') return { focusPath: rows[0]!.path };
  if (key === 'End') return { focusPath: rows[rows.length - 1]!.path };

  if (key === 'ArrowDown') {
    if (index < 0) return { focusPath: rows[0]!.path };
    return { focusPath: rows[Math.min(rows.length - 1, index + 1)]!.path };
  }
  if (key === 'ArrowUp') {
    if (index < 0) return { focusPath: rows[0]!.path };
    return { focusPath: rows[Math.max(0, index - 1)]!.path };
  }

  if (index < 0) return null;
  const row = rows[index]!;

  if (key === 'ArrowRight') {
    if (row.kind !== 'directory') return null;
    if (!row.expanded) return { togglePath: row.path, focusPath: row.path };
    const next = rows[index + 1];
    if (next && next.depth > row.depth) return { focusPath: next.path };
    return null;
  }

  if (key === 'ArrowLeft') {
    if (row.kind === 'directory' && row.expanded) {
      return { togglePath: row.path, focusPath: row.path };
    }
    if (row.parentPath !== null) return { focusPath: row.parentPath };
    return null;
  }

  if (key === 'Enter' || key === ' ') {
    if (row.kind === 'directory') return { togglePath: row.path, focusPath: row.path };
    return { openPath: row.path };
  }

  return null;
}

/**
 * Human summary for the truncated-listing notice. `limit` is the effective
 * backend cap (≤2000).
 */
export function truncatedTreeNotice(limit: number): string {
  return `Showing the first ${limit.toLocaleString('en-US')} files — the list is capped.`;
}

/** Empty-workspace copy for the Files panel. */
export const FILES_EMPTY_LABEL = 'No files in this workspace.';
