import { expect, it } from 'vitest';
import type { WorkspaceFileContent } from '../contract';
import { completeFileText, filePaths, matchesFileLabel } from '../lib/filePathCopy';

const documentFile = (content: string): WorkspaceFileContent => ({
  path: 'src/test.ts', dir: 'src', name: 'test.ts', language: 'TypeScript', extension: 'ts',
  content, binary: false, truncated: false, size: new TextEncoder().encode(content).length, mtime_ms: 0,
});

it('uses the byte-checked snapshot, retaining raw source, Unicode, a BOM and line endings', () => {
  for (const content of ['\ufeff<script>🌒</script>  \r\n', '  \r\t', '👋'.repeat(128 * 1024)]) {
    const file = documentFile(content);
    for (const kind of ['none', 'markdown', 'mermaid', 'html', 'table'] as const) {
      expect(completeFileText(file, kind)).toBe(content);
    }
    expect(completeFileText({ ...file, size: file.size - 1 }, 'none')).toBeNull();
  }
});

it('withholds partial, empty, malformed, binary, Office and media content', () => {
  const file = documentFile('abc');
  for (const kind of ['office', 'image', 'audio', 'video', 'pdf'] as const) {
    expect(completeFileText(file, kind)).toBeNull();
  }
  for (const changes of [
    documentFile(''), documentFile('\ud800'), documentFile('a'.repeat(9000) + '\0'),
    documentFile('x'.repeat(512 * 1024 + 1)), { size: 3.5 }, { size: NaN }, { size: 4 },
    { size: 2 }, { truncated: true }, { binary: true },
    { office: { kind: 'document' as const, sections: [], truncated: false } },
  ]) expect(completeFileText({ ...file, ...changes }, 'none')).toBeNull();
});

it.each([
  ['/', '/src/工具 box.ts'],
  ['/home/Zoë/repo/', '/home/Zoë/repo/src/工具 box.ts'],
  ['C:\\', 'C:\\src\\工具 box.ts'],
  ['d:/my Project', 'd:\\my Project\\src\\工具 box.ts'],
  ['\\\\?\\D:\\Work', 'D:\\Work\\src\\工具 box.ts'],
  ['//server/share/dir/', '\\\\server\\share\\dir\\src\\工具 box.ts'],
  ['\\\\server\\share', '\\\\server\\share\\src\\工具 box.ts'],
  ['\\\\?\\UNC\\server\\share', '\\\\server\\share\\src\\工具 box.ts'],
])('uses the listed relative spelling and native full paths under %s', (root, full) => {
  const relative = 'src/工具 box.ts';
  expect(filePaths(root, relative)).toEqual({ relative, full });
});

it('rejects malformed, absolute, ambiguous and undisplayable names without guessing a parent', () => {
  for (const name of [
    '', '.', '..', 'x/..', '../mine', 'x/./y', 'x//y', '/root/file', '//share/dir',
    'file:///file', 'D:/absolute', 'd:relative', 'dir\\file', 'mid\npath', 'fake\u202epath',
    'a\0b', ' x', 'y ', 'x/\udfff', 'a'.repeat(4097),
  ]) {
    expect(filePaths('/root', name)).toBeNull();
    expect(filePaths('C:\\root', name)).toBeNull();
  }
  for (const root of ['', 'here', 'C:', 'C:tmp', '//host', '//./C:/', '//?/volume/name',
    '/root/../there', '/root\\\\other', '/a//b/', '\\\\server\\..\\share', '/bad\tpath']) {
    expect(filePaths(root, 'file')).toBeNull();
  }
  for (const path of ['x/CON.txt', 'x/Lpt2', 'name:ads', 'trailing.', 'folder /descendant', 'file*']) {
    expect(filePaths('D:\\root', path)).toBeNull();
  }
  expect(filePaths('/repo', 'a/#1 [draft] %.rs')).toEqual({
    relative: 'a/#1 [draft] %.rs', full: '/repo/a/#1 [draft] %.rs',
  });
  expect(matchesFileLabel({ path: 'x/yes', name: 'no', dir: 'x' })).toBe(false);
  expect(matchesFileLabel({ path: 'x/yes', name: 'yes', dir: 'y' })).toBe(false);
  expect(matchesFileLabel({ path: 'x/yes', name: 'yes', dir: 'x' })).toBe(true);
});
