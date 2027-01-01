// T32 workspace Files tree model: pure, deterministic helpers for building a
// hierarchical tree from the bounded backend file list (`list_workspace_tree`),
// flattening it to visible rows, expand/collapse state, active-row selection
// and keyboard navigation (↑/↓/←/→/Home/End/Enter/Space). No React/DOM/Tauri
// here so every rule is unit-testable.

import type { WorkspaceDirectoryPage, WorkspaceDirectoryQuery } from '../contract';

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

/** A display hint, valid only for the next listing of this exact owner.
 * Keep no rows, results, search strings, Git markers or native handles. */
export interface TreePosition {
  readonly path: string;
  readonly expanded: readonly string[];
  /** Explicit jumps belong to one fresh listing and one exact row kind. */
  readonly jump?: { readonly kind: 'file' | 'directory'; readonly tick: number };
  /** Top of the chosen row as a fraction of the visible tree height. */
  readonly offset: number | null;
}

const RETURN_FOLDERS = 128;
const RETURN_UNITS = 16_384;

export function treePosition(path: string, rows: readonly FileTreeRow[], offset: number | null,
  verified: (directory: string) => boolean): TreePosition {
  const expanded: string[] = [];
  let remaining = RETURN_UNITS;
  for (const row of rows) {
    if (expanded.length === RETURN_FOLDERS || !remaining) break;
    if (row.kind !== 'directory' || !row.expanded || row.path.length > remaining || !verified(row.path)) continue;
    expanded.push(row.path);
    remaining -= row.path.length;
  }
  return { path, expanded, offset: offset !== null && offset >= 0 && offset < 1 ? offset : null };
}

function treeBranch(target: string, paths: readonly string[]) {
  const folders = new Set<string>();
  let remaining = RETURN_UNITS;
  for (let i = target.indexOf('/'); i > 0; i = target.indexOf('/', i + 1)) {
    if (folders.size === RETURN_FOLDERS || i > remaining) return null;
    const parent = target.slice(0, i);
    if (paths.includes(parent)) return null;
    folders.add(parent);
    remaining -= i;
  }
  return { folders, remaining };
}

/** An exact directory reply can confirm an empty folder, without a child
 * to infer it from. Apply the same limits as a return to a listed path. */
export function verifiedDirectoryBranch(path: string): ReadonlySet<string> | null {
  return path ? treeBranch(path + '/', [])?.folders ?? null : null;
}

/** The caller supplies only names verified in the new native response. A
 * missing, duplicate or file/directory-ambiguous target restores nothing.
 * Parent folders take priority over optional branches on a very deep tree. */
export function restoreTreeFolders(position: TreePosition, paths: readonly string[]): ReadonlySet<string> | null {
  const { path } = position;
  const directory = position.jump?.kind === 'directory';
  const prefix = path + '/';
  if (!path || paths.some(p => p.startsWith(prefix)) !== directory) return null;
  if (position.jump && new Set(paths).size !== paths.length) return null;
  if (directory ? paths.includes(path) : paths.filter(p => p === path).length !== 1) return null;
  const target = directory ? prefix : path;
  const branch = treeBranch(target, paths);
  if (!branch) return null;
  const { folders } = branch;
  let { remaining } = branch;
  const wanted = new Set(position.expanded.slice(0, RETURN_FOLDERS));
  for (const name of paths) {
    if (!wanted.size || !remaining || folders.size === RETURN_FOLDERS) break;
    let depth = 0;
    for (let i = name.indexOf('/'); i > 0 && depth++ < RETURN_FOLDERS; i = name.indexOf('/', i + 1)) {
      const dir = name.slice(0, i);
      if (!wanted.delete(dir) || folders.has(dir) || dir.length > remaining || paths.includes(dir)) continue;
      folders.add(dir);
      remaining -= dir.length;
      if (!wanted.size || folders.size === RETURN_FOLDERS) break;
    }
  }
  return folders;
}

/** Move one viewport, retaining one visible row as context. Measurements
 * are in the same coordinate space so app zoom does not affect the count. */
export function treePageIndex(index: number, length: number, viewport: number, pitch: number, down: boolean) {
  if (!Number.isInteger(index) || !Number.isInteger(length) || index < 0 || index >= length || !Number.isFinite(viewport) ||
      !Number.isFinite(pitch) || pitch <= 0 || viewport <= 0) return null;
  // Fractional zoom can place the last row a fraction of a pixel outside
  // the viewport even when the unscaled tree fits an exact number of rows.
  const page = Math.max(1, Math.floor((viewport + 0.5) / pitch) - 1);
  return Math.min(length - 1, Math.max(0, index + (down ? page : -page)));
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
export function buildFileTree(paths: readonly string[], folders: ReadonlySet<string> = new Set()): FileTreeNode[] {
  const root = new Map<string, MutableNode>();
  for (const raw of folders.size ? [...paths, ...folders] : paths) {
    if (typeof raw !== 'string' || raw.length === 0) continue;
    if (raw.startsWith('/') || raw.startsWith('\\') || raw.includes('\\')) continue;
    const segments = raw.split('/').filter((segment) => segment.length > 0 && segment !== '.');
    if (segments.length === 0 || segments.some((segment) => segment === '..')) continue;
    let level = root;
    let prefix = '';
    for (let index = 0; index < segments.length; index += 1) {
      const segment = segments[index]!;
      const isFile = index === segments.length - 1 && !folders.has(raw);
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

export type DirectoryPages = ReadonlyMap<string, WorkspaceDirectoryPage>;

function childPath(folder: string, name: string) {
  return folder ? folder + '/' + name : name;
}

/** Only accept a complete, well-formed response to the exact query. A
 * continuation cannot replace a prior row or silently restart at page one. */
export function addDirectoryPage(
  pages: DirectoryPages,
  query: WorkspaceDirectoryQuery,
  page: WorkspaceDirectoryPage | null,
  visible: (path: string) => boolean,
): DirectoryPages | null {
  const { folder, after, focus } = query;
  const previous = after ? pages.get(folder) : undefined;
  if (!page || page.folder !== folder || page.selected !== focus ||
      (folder !== '' && !visible(folder)) || !Array.isArray(page.entries) || page.entries.length > 200 ||
      (after && (!previous || previous.next !== after || focus !== null || !page.entries.length))) return null;
  const ancestors = ancestorDirectories(folder);
  const segments = folder.split('/');
  for (const [index, parent] of ['', ...ancestors].entries()) {
    const ancestor = pages.get(parent);
    if (ancestor && (ancestor.selected === segments[index] ||
        ancestor.entries.some(child => child.name === segments[index] && !child.directory))) return null;
  }
  const entries = [...(previous?.entries ?? [])];
  const total = entries.length + page.entries.length;
  if (total > 65536 || (page.next !== null && (typeof page.next !== 'string' || !page.entries.length ||
      !/^[1-9]\d{0,4}-[a-f0-9]{64}$/.test(page.next) || !page.next.startsWith(total + '-')))) return null;
  const valid = (name: string) => typeof name === 'string' && !!name && !/[/\\:]/.test(name) &&
    new TextEncoder().encode(name).length <= 1024 && visible(childPath(folder, name));
  const taken = new Set(entries.map(entry => entry.name));
  const selected = focus ?? previous?.selected ?? null;
  if (selected !== null && !valid(selected)) return null;
  let bytes = 0;
  for (const child of page.entries) {
    if (!child || typeof child.directory !== 'boolean' || !valid(child.name) || taken.has(child.name) ||
        (child.name === selected && child.directory)) return null;
    bytes += new TextEncoder().encode(child.name).length;
    if (bytes > 128 * 1024) return null;
    taken.add(child.name);
    entries.push(child);
  }
  if (after) {
    const newFiles = new Set(page.entries.filter(child => !child.directory).map(child => childPath(folder, child.name)));
    for (const path of pages.keys()) {
      if (newFiles.has(path) || ancestorDirectories(path).some(parent => newFiles.has(parent))) return null;
    }
  }
  const updated = new Map(pages);
  // A fresh page may contain replacements. Never attach previously
  // expanded descendants to a newly verified folder at the same name.
  if (!after) {
    for (const path of pages.keys()) {
      if (!folder || path.startsWith(folder + '/')) updated.delete(path);
    }
  }
  updated.set(folder, { folder, selected, next: page.next, entries });
  return updated;
}

export function directoryTree(
  paths: readonly string[], pages: DirectoryPages,
): FileTreeNode[] {
  if (!pages.size) return buildFileTree(paths);
  const covered = (path: string) => pages.has('') || ancestorDirectories(path).some(parent => pages.has(parent));
  // A loaded directory replaces that part of the sampled tree. No denied,
  // removed or not-yet-loaded child can leak back through the initial sample.
  const files = paths.filter(path => !covered(path));
  const folders = new Set<string>();
  for (const { folder, entries, selected } of pages.values()) {
    if (folder) folders.add(folder);
    for (const child of entries) {
      const path = childPath(folder, child.name);
      if (child.directory) folders.add(path);
      else files.push(path);
    }
    if (selected) files.push(childPath(folder, selected));
  }
  return buildFileTree(files, folders);
}

export function directoryExpansion(pages: DirectoryPages, expanded: ReadonlySet<string>) {
  if (!pages.size) return expanded;
  const loaded = new Set<string>();
  for (const folder of pages.keys()) {
    loaded.add(folder);
    for (const parent of ancestorDirectories(folder)) loaded.add(parent);
  }
  return new Set([...expanded].filter(path => loaded.has(path) ||
    (!pages.has('') && !ancestorDirectories(path).some(parent => pages.has(parent)))));
}

export function nextDirectoryPage(pages: DirectoryPages, path: string | null, open: ReadonlySet<string>) {
  if (path) {
    for (const folder of [path, ...ancestorDirectories(path).reverse()]) {
      if (open.has(folder) && pages.get(folder)?.next) return pages.get(folder);
    }
  }
  const root = pages.get('');
  return root?.next ? root : undefined;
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

/** A complete inventory, unlike a search or a truncated page, can prove a
 * folder disappeared. Keep expanded descendants of temporarily closed folders. */
export function pruneTreeFolders(expanded: ReadonlySet<string>, tree: readonly FileTreeNode[]): ReadonlySet<string> {
  if (!expanded.size) return expanded;
  const kept = new Set<string>();
  const collect = (nodes: readonly FileTreeNode[]) => {
    for (const node of nodes) {
      if (node.kind !== 'directory') continue;
      if (expanded.has(node.path)) kept.add(node.path);
      collect(node.children);
    }
  };
  collect(tree);
  return kept.size === expanded.size ? expanded : kept;
}

/** A removed file can take its last visible parent with it. Prefer a
 * neighboring item at the deepest surviving level over the first root. */
export function refreshedTreeFocus(rows: readonly FileTreeRow[], path: string, kind: FileTreeRow['kind']): string | null {
  if (rows.some(row => row.path === path)) return path;
  const folders = new Set(rows.filter(row => row.kind === 'directory').map(row => row.path));
  let target = path;
  let parent: string | null = null;
  while (target.includes('/')) {
    const prefix = target.slice(0, target.lastIndexOf('/'));
    if (folders.has(prefix)) {
      parent = prefix;
      break;
    }
    target = prefix;
  }
  const name = target.slice(target.lastIndexOf('/') + 1);
  const levelKind = target === path ? kind : 'directory';
  const siblings = rows.filter(row => row.parentPath === parent && row.kind === levelKind);
  return siblings.find(row => compareTreeNames(row.name, name) > 0)?.path ??
    siblings.at(-1)?.path ?? parent ?? rows[0]?.path ?? null;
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
