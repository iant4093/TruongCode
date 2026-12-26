import { describe, expect, it } from 'vitest';
import type { ReviewFile } from '../contract';
import { folderOrder, folderRows, revealFolders } from '../lib/reviewFolders';
import { reviewPaths } from '../lib/reviewPaths';

function file(path: string, status: ReviewFile['status'] = 'modified'): ReviewFile {
  return { path, status, diff: '', additions: 1, deletions: 0, binary: false, truncated: false };
}

describe('folder view of authorized changes', () => {
  it('keeps directory and deleted file collisions distinct without changing identities or source order', () => {
    const files = [file('src', 'deleted'), file('src/f.txt'), file('src/x/z.txt', 'added'), file('a.txt')];
    const copy = [...files];
    const ordered = folderOrder(files)!;
    const rows = folderRows(ordered, new Set());
    expect(rows.map(r => r.key)).toEqual([
      'folder:src', 'folder:src/x', 'file:src/x/z.txt', 'file:src/f.txt', 'file:a.txt', 'file:src',
    ]);
    expect(rows[0]).toMatchObject({ level: 1, count: 2, size: 3, position: 1, parent: null });
    expect(rows[3]).toMatchObject({ level: 2, count: 1, size: 2, position: 2, parent: 'folder:src' });
    expect(rows[2].file).toBe(files[2]);
    expect(rows[5].file).toBe(files[0]);
    expect(files).toEqual(copy);
    expect(folderRows(ordered, new Set(['src'])).map(r => r.key)).toEqual(['folder:src', 'file:a.txt', 'file:src']);
  });

  it('preserves case and exact Unicode, searching renames without treating old names as separate files', () => {
    const moved = { ...file('日本語/One/📁.txt', 'renamed'), old_path: 'old/Café note.txt' };
    const ordered = folderOrder([file('日本語/one/📁.txt'), file('e\u0301/item'), file('é/item'), moved])!;
    const rows = folderRows(ordered, new Set());
    expect(rows.filter(r => !r.file).map(r => r.label)).toEqual(['e\u0301', 'é', '日本語', 'One', 'one']);
    expect(rows.filter(r => r.file)).toHaveLength(4);
    const result = reviewPaths(ordered, null, 'old\\Cafe\u0301 note');
    const filtered = folderRows(result.files, new Set());
    expect(filtered).toHaveLength(2);
    expect(filtered[0].label).toBe('日本語/One');
    expect(filtered[1].file).toBe(moved);
  });

  it('compresses thousands of nested segments and stays bounded across every branching level', () => {
    const dir = 'x/'.repeat(1960);
    const ordered = folderOrder([file(dir + 'alpha'), file(dir + 'beta')])!;
    const rows = folderRows(ordered, new Set());
    expect(rows).toHaveLength(3);
    expect(rows[0].label).toBe(dir.slice(0, -1));
    const many = Array.from({ length: 200 }, (_, n) => file('d/'.repeat(n + 1) + 'z'));
    const forest = folderRows(folderOrder(many)!, new Set());
    expect(forest).toHaveLength(400);
    expect(forest[200].file).toBe(many[199]);
    expect(forest.at(-1)?.file).toBe(many[0]);
    expect(folderOrder([...many, file('above-bound')])).toBeNull();
  });

  it('reveals only ancestors of the requested file and preserves sibling and child closures', () => {
    const closed = new Set(['a', 'a/b', 'ab', 'a/c', 'a/b/notes', 'a/b/item']);
    expect(revealFolders(closed, 'file')).toBe(closed);
    expect([...revealFolders(closed, 'a/b/item')]).toEqual(['ab', 'a/c', 'a/b/notes', 'a/b/item']);
    expect(closed.size).toBe(6);
  });

  it('retains the status view for ambiguous, malformed, or ungroupable paths', () => {
    for (const path of ['src/f', '/root', '../z', 'a//b', 'a\\b', 'a/./z', 'C:/z', 'a/\u202ez', 'a/\u0085z']) {
      expect(folderOrder([file('src/f'), file(path)]), path).toBeNull();
    }
    expect(folderOrder([file('src/f'), { ...file('z', 'renamed'), old_path: '../hidden' }])).toBeNull();
    expect(folderOrder([file('src/f')])).toBeNull();
    expect(folderOrder([file('root'), file('other')])).toBeNull();
  });
});
