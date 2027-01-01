import { describe, expect, it } from 'vitest';
import {
  FILES_EMPTY_LABEL,
  addDirectoryPage,
  ancestorDirectories,
  directoryExpansion,
  directoryTree,
  nextDirectoryPage,
  buildFileTree,
  compareTreeNames,
  expandAncestors,
  handleTreeKey,
  pickTreeFocus,
  pruneTreeFolders,
  refreshedTreeFocus,
  restoreTreeFolders,
  treePageIndex,
  treePosition,
  toggleExpanded,
  truncatedTreeNotice,
  verifiedDirectoryBranch,
  visibleTreeRows,
  type FileTreeRow,
} from '../lib/fileTree';

const PATHS = [
  'README.md',
  'docs/notes.md',
  'src/App.tsx',
  'src/components/Button.tsx',
  'src/components/ui/Icon.tsx',
  'src/main.tsx',
  'Zebra.txt',
];

describe('listing one verified folder at a time', () => {
  const visible = (path: string) => !path.split('/').some(part => part.startsWith('.'));
  const query = { folder: 'src', after: null, focus: null };
  const next = '2-' + 'a'.repeat(64);
  const entries = [{ name: 'nested', directory: true }, { name: 'read.rs', directory: false }];
  const receipt = { folder: 'src', entries, next, selected: null };
  const first = addDirectoryPage(new Map(), query, receipt, visible)!;

  it('replaces the sample locally and never restores removed children under a refreshed parent', () => {
    const expanded = new Set(['src', 'src/nested', 'src/obsolete', 'other']);
    const files = ['src/obsolete/item.rs', 'src/sample.rs', 'other/sample.rs'];
    const child = { folder: 'src/nested', entries: [], selected: 'outside.rs', next: null };
    const pages = addDirectoryPage(first, { ...query, folder: child.folder, focus: child.selected }, child, visible)!;
    const rows = visibleTreeRows(directoryTree(files, pages), directoryExpansion(pages, expanded));
    expect(rows.map(row => row.path)).toEqual([
      'other', 'other/sample.rs', 'src', 'src/nested', 'src/nested/outside.rs', 'src/read.rs',
    ]);
    expect(directoryExpansion(first, expanded)).toEqual(new Set(['src', 'other']));
    expect(nextDirectoryPage(pages, 'src/nested/outside.rs', expanded)).toEqual(receipt);
    expect(nextDirectoryPage(pages, 'other/sample.rs', expanded)).toBeUndefined();
    expect(addDirectoryPage(pages, query, receipt, visible)).toEqual(first);
    const root = addDirectoryPage(pages, { ...query, folder: '' }, { ...receipt, folder: '' }, visible)!;
    expect([...root.keys()]).toEqual(['']);
    expect(nextDirectoryPage(root, null, expanded)?.next).toBe(next);
    expect(visibleTreeRows(directoryTree(files, root), expanded).map(row => row.path)).toEqual(['nested', 'read.rs']);
  });

  it('accepts a continuation once and deduplicates the selected row when its page arrives', () => {
    const selected = 'later.rs';
    const start = addDirectoryPage(first, { ...query, focus: selected }, { ...receipt, selected }, visible)!;
    const continuation = { ...query, after: next };
    const page = { ...receipt, entries: [{ name: selected, directory: false }], next: null };
    const end = addDirectoryPage(start, continuation, page, visible)!;
    expect(end.get('src')?.entries).toHaveLength(3);
    expect(end.get('src')?.selected).toBe(selected);
    expect(directoryTree([], end)[0]?.children.map(row => row.name)).toEqual(['nested', 'later.rs', 'read.rs']);
    expect(addDirectoryPage(start, continuation, receipt, visible)).toBeNull();
    expect(addDirectoryPage(end, continuation, page, visible)).toBeNull();
    expect(addDirectoryPage(first, { ...continuation, focus: selected }, { ...page, selected }, visible)).toBeNull();
    expect(addDirectoryPage(first, continuation, { ...page, entries: [] }, visible)).toBeNull();
    expect(first.get('src')).toEqual(receipt);
  });

  it('rejects the entire reply for a foreign directory, selection, stale offset, hidden or malformed entry', () => {
    for (const invalid of [null, { ...receipt, folder: 'lib' }, { ...receipt, selected: 'nested' },
      { ...receipt, next: '3-' + 'a'.repeat(64) }, { ...receipt, next: 'bogus' },
      { ...receipt, entries: [entries[0]!, entries[0]!] },
      { ...receipt, entries: Array.from({ length: 201 }, (_, i) => ({ name: String(i), directory: false })), next: null },
      ...['', '..', '.env', 'C:', 'a\\b', 'a/b', 'x'.repeat(1025)].map(name => ({
        ...receipt, entries: [{ name, directory: false }], next: null,
      })),
    ]) expect(addDirectoryPage(first, query, invalid, visible)).toBeNull();
    expect(addDirectoryPage(first, { ...query, focus: 'nested' }, { ...receipt, selected: 'nested' }, visible)).toBeNull();
    expect(first.get('src')).toEqual(receipt);
  });
});

describe('refreshing visible folder rows', () => {
  it('preserves live, collapsed descendants and drops only missing or replaced directories', () => {
    const tree = buildFileTree(PATHS);
    const kept = new Set(['docs', 'src/components/ui']);
    expect(pruneTreeFolders(kept, tree)).toBe(kept);
    expect(pruneTreeFolders(new Set([...kept, 'gone', 'src/App.tsx', 'src/components/missing']), tree)).toEqual(kept);
    expect(pruneTreeFolders(kept, [])).toEqual(new Set());
  });

  it('prefers a sibling at the deepest remaining level, then a live parent, without synthesizing rows', () => {
    const rows = visibleTreeRows(buildFileTree(PATHS), new Set(['src', 'src/components']));
    expect(refreshedTreeFocus(rows, 'src/App.tsx', 'file')).toBe('src/App.tsx');
    expect(refreshedTreeFocus(rows, 'src/b.ts', 'file')).toBe('src/main.tsx');
    expect(refreshedTreeFocus(rows, 'src/z.ts', 'file')).toBe('src/main.tsx');
    expect(refreshedTreeFocus(rows, 'src/broken/module/x.rs', 'file')).toBe('src/components');
    expect(refreshedTreeFocus(rows, 'src/components/ui/Icon.tsx', 'file')).toBe('src/components/ui');
    expect(refreshedTreeFocus([], 'src/z.ts', 'file')).toBeNull();
  });
});

describe('returning to a freshly listed file tree', () => {
  const path = 'src/components/ui/Icon.tsx';

  it('bounds a directly verified empty directory just like the branch to a listed child', () => {
    const path = 'src/views/shared';
    expect(verifiedDirectoryBranch(path)).toEqual(new Set(['src', 'src/views', path]));
    expect(verifiedDirectoryBranch('')).toBeNull();
    expect(verifiedDirectoryBranch('a/'.repeat(128) + 'b')).toBeNull();
    const tooManyUnits = ('folder-name/'.repeat(56) + 'last');
    expect(verifiedDirectoryBranch(tooManyUnits)).toBeNull();
    const position = { path: tooManyUnits, expanded: [], offset: null, jump: { kind: 'directory' as const, tick: 1 } };
    expect(restoreTreeFolders(position, [tooManyUnits + '/child'])).toBeNull();
  });

  it('requires a fresh exact child path for a folder and rejects file collisions and repeated answers', () => {
    const folder = { path: 'src/components', expanded: [], offset: null, jump: { kind: 'directory' as const, tick: 1 } };
    expect(restoreTreeFolders(folder, PATHS)).toEqual(new Set(['src', 'src/components']));
    for (const invalid of [[], ['src/components2/new'], ['src/Components/x'], [path, path],
      [path, 'src/components'], [path, 'src']]) expect(restoreTreeFolders(folder, invalid)).toBeNull();
    const deep = 'x/'.repeat(128) + 'last';
    expect(restoreTreeFolders({ ...folder, path: deep }, [deep + '/file'])).toBeNull();
  });

  it('requires a single exact file and unambiguous branches for an explicit jump', () => {
    const source = { path, expanded: [], offset: null, jump: { kind: 'file' as const, tick: 1 } };
    expect(restoreTreeFolders(source, PATHS)).toEqual(new Set(['src', 'src/components', 'src/components/ui']));
    for (const invalid of [[], ['Icon.tsx'], [path.toLowerCase()], [path, path], [path, 'src'],
      [path, 'x', 'x'], [path + '/file'], [path, path + '/file']]) {
      expect(restoreTreeFolders(source, invalid)).toBeNull();
    }
  });

  it('reveals the target parents and restores only verified, still-listed expanded branches', () => {
    const rows = visibleTreeRows(buildFileTree([...PATHS, 'discard/test.rs', 'empty/test.rs']),
      new Set(['src', 'docs', 'discard', 'empty']));
    const position = treePosition(path, rows, 0.375, folder => folder !== 'discard');
    expect(position).toEqual({ path, expanded: ['docs', 'empty', 'src'], offset: 0.375 });
    expect(restoreTreeFolders(position, PATHS)).toEqual(new Set(['src', 'src/components', 'src/components/ui', 'docs']));
    expect(restoreTreeFolders(position, [path])).toEqual(new Set(['src', 'src/components', 'src/components/ui']));
    expect(restoreTreeFolders(position, [path.replace('Icon.tsx', 'Button.tsx')])).toBeNull();
    expect(restoreTreeFolders(position, [path, path])).toBeNull();
    expect(restoreTreeFolders(position, [path, 'src'])).toBeNull();
    expect(restoreTreeFolders(position, [path, path + '/file'])).toBeNull();
    expect(treePosition(path, rows, Number.NaN, () => false).offset).toBeNull();
    expect(treePosition(path, rows, 1, () => false).offset).toBeNull();
  });

  it('keeps a bounded return point even when the expanded tree has many long directory names', () => {
    for (const width of [5, 500]) {
      const dirs = Array.from({ length: 500 }, (_, i) => String(i).padStart(width, 'a'));
      const files = dirs.map(dir => dir + '/app.ts');
      const rows = visibleTreeRows(buildFileTree(files), new Set(dirs));
      const position = treePosition(path, rows, 0, () => true);
      expect(position.expanded.length).toBeLessThanOrEqual(128);
      expect(position.expanded.join('').length).toBeLessThanOrEqual(16_384);
      const restored = restoreTreeFolders(position, [...files, path])!;
      expect(restored.has('src/components/ui')).toBe(true);
      expect(restored.size).toBeLessThanOrEqual(128);
      expect([...restored].join('').length).toBeLessThanOrEqual(16_384);
    }
    const deep = 'a/'.repeat(129) + 'file.ts';
    expect(restoreTreeFolders({ path: deep, expanded: [], offset: null }, [deep])).toBeNull();
  });

  it('pages one viewport at any scale, keeps one row of context and stops at the boundaries', () => {
    for (const scale of [0.8, 1, 1.2, 1.5]) {
      expect(treePageIndex(5, 200, 280 * scale, 28 * scale, true)).toBe(14);
      expect(treePageIndex(14, 200, 280 * scale, 28 * scale, false)).toBe(5);
    }
    expect(treePageIndex(5, 8, 280, 28, true)).toBe(7);
    expect(treePageIndex(1, 8, 280, 28, false)).toBe(0);
    expect(treePageIndex(3, 8, 24, 28, false)).toBe(2);
    expect(treePageIndex(1, 8, 0, 28, false)).toBeNull();
    expect(treePageIndex(-1, 8, 160, 28, false)).toBeNull();
    expect(treePageIndex(0, 8, 160, Number.NaN, false)).toBeNull();
  });
});

function expanded(paths: string[]): ReadonlySet<string> {
  return new Set(paths);
}

describe('buildFileTree', () => {
  it('builds a nested tree with directories sorted before files at every level', () => {
    const tree = buildFileTree(PATHS);
    expect(tree.map((node) => `${node.kind}:${node.name}`)).toEqual([
      'directory:docs',
      'directory:src',
      'file:README.md',
      'file:Zebra.txt',
    ]);
    const src = tree.find((node) => node.name === 'src')!;
    expect(src.children.map((node) => node.name)).toEqual([
      'components',
      'App.tsx',
      'main.tsx',
    ]);
    const components = src.children.find((node) => node.name === 'components')!;
    expect(components.children.map((node) => node.name)).toEqual(['ui', 'Button.tsx']);
    const ui = components.children.find((node) => node.name === 'ui')!;
    expect(ui.children).toHaveLength(1);
    expect(ui.children[0]).toMatchObject({
      kind: 'file',
      name: 'Icon.tsx',
      path: 'src/components/ui/Icon.tsx',
    });
    expect(ui.path).toBe('src/components/ui');
    expect(ui.children[0]!.children).toEqual([]);
  });

  it('sorts case-insensitively with a deterministic tie-break and keeps directories first', () => {
    const tree = buildFileTree(['b.txt', 'A.txt', 'a.txt', 'z/inner.ts', 'Bdir/file.ts', 'adir/file.ts']);
    expect(tree.map((node) => `${node.kind}:${node.name}`)).toEqual([
      'directory:adir',
      'directory:Bdir',
      'directory:z',
      'file:A.txt',
      'file:a.txt',
      'file:b.txt',
    ]);
    expect(compareTreeNames('A', 'a')).toBe(-1);
    expect(compareTreeNames('a', 'A')).toBe(1);
    expect(compareTreeNames('same', 'same')).toBe(0);
  });

  it('deduplicates repeated paths and ignores empty, absolute, backslash and traversal rows', () => {
    const tree = buildFileTree([
      'src/App.tsx',
      'src/App.tsx',
      '',
      '/etc/passwd',
      '\\windows\\system32',
      '../outside.txt',
      'src/../../escape.txt',
      './src/main.tsx',
      'src//App.tsx',
    ]);
    const rows = visibleTreeRows(tree, expanded(['src']));
    expect(rows.map((row) => row.path)).toEqual(['src', 'src/App.tsx', 'src/main.tsx']);
  });

  it('upgrades a path that is both a file and a directory prefix to a directory', () => {
    const tree = buildFileTree(['thing', 'thing/child.ts']);
    expect(tree).toHaveLength(1);
    expect(tree[0]!.kind).toBe('directory');
    const rows = visibleTreeRows(tree, expanded(['thing']));
    expect(rows.map((row) => `${row.kind}:${row.path}`)).toEqual([
      'directory:thing',
      'file:thing/child.ts',
    ]);
  });

  it('handles an empty list', () => {
    expect(buildFileTree([])).toEqual([]);
  });
});

describe('visibleTreeRows', () => {
  it('hides collapsed subtrees and shows expanded children recursively with depth/parent metadata', () => {
    const tree = buildFileTree(PATHS);
    expect(visibleTreeRows(tree, new Set())).toEqual([
      {
        path: 'docs',
        name: 'docs',
        kind: 'directory',
        depth: 0,
        expanded: false,
        hasChildren: true,
        parentPath: null,
      },
      {
        path: 'src',
        name: 'src',
        kind: 'directory',
        depth: 0,
        expanded: false,
        hasChildren: true,
        parentPath: null,
      },
      {
        path: 'README.md',
        name: 'README.md',
        kind: 'file',
        depth: 0,
        expanded: false,
        hasChildren: false,
        parentPath: null,
      },
      {
        path: 'Zebra.txt',
        name: 'Zebra.txt',
        kind: 'file',
        depth: 0,
        expanded: false,
        hasChildren: false,
        parentPath: null,
      },
    ]);

    const srcRows = visibleTreeRows(tree, expanded(['src'])).filter((row) => row.path.startsWith('src'));
    expect(srcRows.map((row) => `${row.depth}:${row.path}:${row.expanded}`)).toEqual([
      '0:src:true',
      '1:src/components:false',
      '1:src/App.tsx:false',
      '1:src/main.tsx:false',
    ]);
    expect(srcRows[1]!.parentPath).toBe('src');
    expect(srcRows[2]!.parentPath).toBe('src');
    expect(srcRows[2]!.hasChildren).toBe(false);

    const deep = visibleTreeRows(tree, expanded(['src', 'src/components', 'src/components/ui']));
    expect(deep.map((row) => `${row.depth}:${row.path}`)).toEqual([
      '0:docs',
      '0:src',
      '1:src/components',
      '2:src/components/ui',
      '3:src/components/ui/Icon.tsx',
      '2:src/components/Button.tsx',
      '1:src/App.tsx',
      '1:src/main.tsx',
      '0:README.md',
      '0:Zebra.txt',
    ]);
  });

  it('ignores expanded paths that are not directories in the tree', () => {
    const tree = buildFileTree(['src/App.tsx']);
    const rows = visibleTreeRows(tree, expanded(['src', 'src/App.tsx', 'ghost']));
    expect(rows.map((row) => row.path)).toEqual(['src', 'src/App.tsx']);
  });
});

describe('expand/collapse helpers', () => {
  it('toggles directories without mutating the input set', () => {
    const base = expanded(['src']);
    const opened = toggleExpanded(base, 'docs');
    expect([...opened].sort()).toEqual(['docs', 'src']);
    expect([...base]).toEqual(['src']);
    const closed = toggleExpanded(opened, 'src');
    expect([...closed].sort()).toEqual(['docs']);
  });

  it('computes ancestor directories and expands only the missing ones', () => {
    expect(ancestorDirectories('src/components/ui/Icon.tsx')).toEqual([
      'src',
      'src/components',
      'src/components/ui',
    ]);
    expect(ancestorDirectories('README.md')).toEqual([]);
    const base = expanded(['src']);
    const next = expandAncestors(base, 'src/components/ui/Icon.tsx');
    expect([...next].sort()).toEqual(['src', 'src/components', 'src/components/ui']);
    // Already fully expanded → the same set instance (stable state).
    expect(expandAncestors(next, 'src/components/ui/Icon.tsx')).toBe(next);
    expect(expandAncestors(base, 'README.md')).toBe(base);
  });
});

describe('pickTreeFocus', () => {
  const tree = buildFileTree(['src/App.tsx', 'src/main.tsx', 'README.md']);
  const rows = visibleTreeRows(tree, expanded(['src']));

  it('prefers the active row, then the open viewer file, then the first row', () => {
    expect(pickTreeFocus(rows, ['src/main.tsx', 'src/App.tsx'])).toBe('src/main.tsx');
    expect(pickTreeFocus(rows, ['src/components/x.tsx', 'src/App.tsx'])).toBe('src/App.tsx');
    expect(pickTreeFocus(rows, [null, 'ghost'])).toBe('src');
    expect(pickTreeFocus([], ['src'])).toBeNull();
  });
});

describe('handleTreeKey', () => {
  const tree = buildFileTree(['README.md', 'src/App.tsx', 'src/main.tsx', 'src/components/ui/Icon.tsx']);
  const collapsed = visibleTreeRows(tree, new Set());
  const srcOpen = visibleTreeRows(tree, expanded(['src']));
  const deepOpen = visibleTreeRows(tree, expanded(['src', 'src/components', 'src/components/ui']));

  it('moves with ArrowUp/ArrowDown and clamps at both ends without wrapping', () => {
    expect(handleTreeKey(collapsed, 'src', 'ArrowDown', new Set())).toEqual({ focusPath: 'README.md' });
    expect(handleTreeKey(collapsed, 'src', 'ArrowUp', new Set())).toEqual({ focusPath: 'src' });
    expect(handleTreeKey(collapsed, collapsed[collapsed.length - 1]!.path, 'ArrowDown', new Set())).toEqual({
      focusPath: collapsed[collapsed.length - 1]!.path,
    });
    expect(handleTreeKey(collapsed, null, 'ArrowDown', new Set())).toEqual({ focusPath: 'src' });
    expect(handleTreeKey(collapsed, null, 'ArrowUp', new Set())).toEqual({ focusPath: 'src' });
    expect(handleTreeKey(collapsed, 'src', 'Home', new Set())).toEqual({ focusPath: 'src' });
    expect(handleTreeKey(collapsed, 'src', 'End', new Set())).toEqual({
      focusPath: collapsed[collapsed.length - 1]!.path,
    });
    expect(handleTreeKey([], null, 'ArrowDown', new Set())).toBeNull();
  });

  it('expands a collapsed directory with ArrowRight and enters an expanded one', () => {
    expect(handleTreeKey(collapsed, 'src', 'ArrowRight', new Set())).toEqual({
      togglePath: 'src',
      focusPath: 'src',
    });
    // src is expanded: its first child is the components directory.
    expect(handleTreeKey(srcOpen, 'src', 'ArrowRight', expanded(['src']))).toEqual({
      focusPath: 'src/components',
    });
    // A file has no children; right does nothing.
    expect(handleTreeKey(srcOpen, 'src/App.tsx', 'ArrowRight', expanded(['src']))).toBeNull();
    // A fully expanded directory with a visible first child enters it.
    expect(
      handleTreeKey(deepOpen, 'src', 'ArrowRight', expanded(['src', 'src/components', 'src/components/ui'])),
    ).toEqual({ focusPath: 'src/components' });
  });

  it('collapses an expanded directory with ArrowLeft and otherwise moves to the parent', () => {
    expect(handleTreeKey(srcOpen, 'src', 'ArrowLeft', expanded(['src']))).toEqual({
      togglePath: 'src',
      focusPath: 'src',
    });
    expect(handleTreeKey(srcOpen, 'src/App.tsx', 'ArrowLeft', expanded(['src']))).toEqual({
      focusPath: 'src',
    });
    // Collapsed top-level directory: nothing above it.
    expect(handleTreeKey(collapsed, 'src', 'ArrowLeft', new Set())).toBeNull();
    // Nested child whose parent is collapsed (should not normally be visible,
    // but the helper still resolves to the parent row when it is present).
    expect(
      handleTreeKey(deepOpen, 'src/components/ui/Icon.tsx', 'ArrowLeft', expanded(['src', 'src/components', 'src/components/ui'])),
    ).toEqual({ focusPath: 'src/components/ui' });
  });

  it('toggles directories and opens files with Enter/Space', () => {
    expect(handleTreeKey(collapsed, 'src', 'Enter', new Set())).toEqual({
      togglePath: 'src',
      focusPath: 'src',
    });
    expect(handleTreeKey(srcOpen, 'src/App.tsx', 'Enter', expanded(['src']))).toEqual({
      openPath: 'src/App.tsx',
    });
    expect(handleTreeKey(collapsed, 'src', ' ', new Set())).toEqual({
      togglePath: 'src',
      focusPath: 'src',
    });
    expect(handleTreeKey(srcOpen, 'src/main.tsx', ' ', expanded(['src']))).toEqual({
      openPath: 'src/main.tsx',
    });
    expect(handleTreeKey(collapsed, 'src', 'Escape', new Set())).toBeNull();
    expect(handleTreeKey(collapsed, 'src', 'a', new Set())).toBeNull();
  });

  it('starts from the first row when the current path is no longer visible', () => {
    const rows: FileTreeRow[] = visibleTreeRows(tree, new Set());
    expect(handleTreeKey(rows, 'missing', 'ArrowDown', new Set())).toEqual({
      focusPath: 'src',
    });
    expect(handleTreeKey(rows, 'missing', 'Enter', new Set())).toBeNull();
  });
});

describe('copy helpers', () => {
  it('formats the truncation notice and empty label', () => {
    expect(truncatedTreeNotice(2000)).toBe('Showing the first 2,000 files — the list is capped.');
    expect(truncatedTreeNotice(50)).toContain('50 files');
    expect(FILES_EMPTY_LABEL).toBe('No files in this workspace.');
  });
});
