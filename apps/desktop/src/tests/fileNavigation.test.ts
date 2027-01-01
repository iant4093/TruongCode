import { describe, expect, it } from 'vitest';
import type { ReviewFile } from '../contract';
import { fileTargetLabel, replyTarget, reviewFileTarget, reviewFindTargets, toolFileTarget } from '../lib/fileNavigation';

const workspace = '/work/demo';
const file = (path: string, line?: number, endLine?: number) => ({
  kind: 'file', path, ...(line ? { line } : {}), ...(endLine ? { endLine } : {}),
});
const diff = '--- a/src/old.rs\n+++ b/src/new.rs\n@@ -9,2 +9,2 @@\n first\n-old\n+new\n';

describe('transcript link destinations', () => {
  it.each([
    ['src/lib.rs:24', 'src/lib.rs', 24, undefined],
    ['./src/lib.rs#L24-L40', 'src/lib.rs', 24, 40],
    ['src\\main.rs:7-11', 'src/main.rs', 7, 11],
    ['/work/demo/src/hello%20world.rs#L1', 'src/hello world.rs', 1, undefined],
    ['file:///work/demo/%C3%A9%23%25.md:7', 'é#%.md', 7, undefined],
    ['file://localhost/work/demo/file.md', 'file.md', undefined, undefined],
    ['README.md', 'README.md', undefined, undefined],
  ] as const)('routes %s inside the current workspace', (href, path, line, endLine) => {
    expect(replyTarget(href, workspace)).toEqual(file(path, line, endLine));
  });

  it('matches Windows drive paths on boundaries without changing the case of the file', () => {
    for (const href of ['file:///D:/My%20Repo/Src/Rust.rs:8', 'd:\\My Repo\\Src/Rust.rs#L8']) {
      expect(replyTarget(href, 'D:\\My Repo\\')).toEqual(file('Src/Rust.rs', 8));
    }
    for (const href of ['C:\\My Repo\\x', 'D:Src\\x', 'D:/My Repo2/x', '\\\\server\\share\\x', '\\\\?\\D:\\My Repo\\x']) {
      expect(replyTarget(href, 'D:\\My Repo')).toBeNull();
    }
  });

  it.each([
    '', ' ../a', '/work/demo-old/file', '/outside', '//example.com/a', '\\\\host\\file',
    '../out', '.\\..\\out', '/work/demo/../demo/file', 'a//b', 'dir/./file', 'file:///etc/passwd',
    'file://other/work/demo/a', 'file:foo', 'file:////work/demo/file', 'file:///work/demo/a?path=1',
    'a%2Fb', 'a%5Cb', '%2e%2e/file', '%252e%252e/file', 'bad%FA', 'bad%', '%00foo',
    'a%0Ab.rs', 'dir/%E2%80%AEexe', 'a?b', 'foo:ads', 'src/CON.txt', 'src/NUL', 'a./b', 'file%20',
    '#L1', 'a.rs#L0', 'a.rs:4294967296', 'a.rs#L34-L11', 'a.rs#L2-x', 'a.rs#anchor',
    'javascript:alert(1)', 'javascript:123', 'javascript%3A123', 'data:text/plain,abc', 'blob:1',
    'tauri://localhost/file', 'asset://localhost/file', 'vscode://file/x', 'https:////example.com',
    'http://user:password@example.com/', 'https://example.com\\x', 'mailto:test@example.org%0aBCC:other',
  ])('keeps unsafe or ambiguous %s inert', (href) => {
    expect(replyTarget(href, workspace)).toBeNull();
  });

  it.each([
    ['docs/guide.md#usage-2', 'docs/guide.md', 'usage-2'],
    ['./docs/guide.MARKDOWN#budget_3', 'docs/guide.MARKDOWN', 'budget_3'],
    ['file:///work/demo/plan%20%232.mdx#%C3%9CBER%20%E5%89%8D%E7%AB%AF', 'plan #2.mdx', 'ÜBER 前端'],
    ['file://localhost/work/demo/doc%2Emd#caf%C3%A9', 'doc.md', 'café'],
  ] as const)('separates the decoded heading from the local path in %s', (href, path, heading) => {
    const target = { kind: 'file' as const, path, heading };
    expect(replyTarget(href, workspace)).toEqual(target);
    expect(fileTargetLabel(target)).toBe('Open ' + path + ' at heading ' + heading);
  });

  it('keeps Markdown line ranges, drive paths and external fragments distinct', () => {
    expect(replyTarget('docs/a.md#L3-L9', workspace)).toEqual(file('docs/a.md', 3, 9));
    expect(replyTarget('docs/a.md#L3-L3', workspace)).toEqual(file('docs/a.md', 3));
    expect(replyTarget('docs/a.md#L3-L4294967296', workspace)).toBeNull();
    expect(replyTarget('docs/a.md:4-6', workspace)).toEqual(file('docs/a.md', 4, 6));
    expect(replyTarget('d:\\repo\\Docs\\Guide.md#overview', 'D:/Repo')).toEqual({
      kind: 'file', path: 'Docs/Guide.md', heading: 'overview',
    });
    const url = 'https://example.org/guide.md#usage';
    expect(replyTarget(url, workspace)).toEqual({ kind: 'external', url });
  });

  it.each([
    '#usage', 'note.txt#usage', 'note.md.txt#usage', 'note.md#', 'note.md#%20', 'note.md#intro#other',
    'note.md#bad%', 'note.md#%250A', 'note.md#%00', 'note.md#%23intro', 'note.md#%2Fintro',
    'note.md#%E2%80%AE', 'note.md#%4C3', 'note.md#L0', 'note.md#L3-L1', 'note.md#L3-x',
    'note.md#L4294967296', 'note.md#intro:3', 'note.md:3#intro', 'note.md#https://example.com',
    'note.md#intro%3Ffoo', '../note.md#intro', '/work/demo-extra/note.md#intro',
    'file://remote/work/demo/guide.md#intro', 'file:///work/demo/../demo/guide.md#intro',
    'file:///work/demo/src%5Cguide.md#intro', 'file:///work/demo/CON.md#intro',
    'file:///work/demo/%252E%252E/guide.md#intro', 'file:///work/demo/guide.md?q=x#intro',
  ])('rejects ambiguous or unsafe local heading %s', (href) => {
    expect(replyTarget(href, workspace)).toBeNull();
  });

  it('classifies only explicit web or mail links as external', () => {
    for (const url of ['https://example.com/a?q=b#c', 'http://localhost:3000/', 'mailto:test@example.org']) {
      expect(replyTarget(url, workspace)).toEqual({ kind: 'external', url });
    }
  });
});

describe('file actions from native output', () => {
  const read = { name: 'read', status: 'completed', arguments: { path: 'src\\file.rs', offset: 8 },
    output: '3: content', isError: false, diff: null } as const;
  it('uses the read offset, tail output or the literal path for a non-line read', () => {
    expect(toolFileTarget(read, workspace)).toEqual(file('src/file.rs', 8));
    expect(toolFileTarget({ ...read, arguments: { filePath: 'src/a%20b', offset: -5 } }, workspace))
      .toEqual(file('src/a%20b', 3));
    expect(toolFileTarget({ ...read, arguments: { file_path: 'book.pdf', pages: '2' } }, workspace))
      .toEqual(file('book.pdf'));
    expect(toolFileTarget({ ...read, arguments: { path: 'art.png', offset: 8 },
      output: 'Read image successfully: art.png' }, workspace)).toEqual(file('art.png'));
    expect(toolFileTarget({ ...read, arguments: { path: 'src' },
      output: 'main.rs\nlib.rs\n' }, workspace)).toBeNull();
    expect(fileTargetLabel({ kind: 'file', path: 'src/file.rs', line: 8 })).toBe('Open src/file.rs at line 8');
  });
  it('carries only valid one-based text ranges, including tail reads resolved from numbered output', () => {
    const target = (offset: unknown, limit: unknown, output = '3: first\n4: second') =>
      toolFileTarget({ ...read, arguments: { path: 'src/readme.md', offset, limit }, output }, workspace);
    expect(target(3, 2)).toEqual(file('src/readme.md', 3, 4));
    expect(target(-2, 2)).toEqual(file('src/readme.md', 3, 4));
    expect(target(undefined, 2)).toEqual(file('src/readme.md', 3, 4));
    expect(target(0xffff_ffff, 2)).toEqual(file('src/readme.md', 0xffff_ffff));
    expect(target(1, 0xffff_ffff)).toEqual(file('src/readme.md', 1, 0xffff_ffff));
    for (const count of [1, 0, -4, 1.5, '5', 2 ** 32, undefined, Infinity]) {
      expect(target(3, count)).toEqual(file('src/readme.md', 3));
    }
    for (const offset of [0, 1.5, '2', 2 ** 32, Infinity]) {
      expect(target(offset, 2)).toEqual(file('src/readme.md', 3));
    }
    expect(target(1, 3, '--- Page 1 ---\nBody')).toEqual(file('src/readme.md'));
    expect(target(1, 3, 'Read image successfully: image.png')).toEqual(file('src/readme.md'));
    expect(target(1, 3, 'file1.txt\nfile2.txt')).toBeNull();
  });

  it('prefers the actual changed path and first changed line, and handles restored patch calls', () => {
    for (const name of ['edit', 'write', 'multiedit', 'apply_patch']) {
      expect(toolFileTarget({ ...read, name, diff }, workspace)).toEqual(file('src/new.rs', 10));
    }
    const patch = { ...read, name: 'apply_patch' };
    expect(toolFileTarget({ ...patch, arguments: { patch: diff } }, workspace)).toEqual(file('src/new.rs', 10));
    expect(toolFileTarget({ ...patch, arguments: { patchText:
      '*** Begin Patch\n*** Update File: scratch/t356/work/apps/desktop/src/old.rs\n*** Move to: src/new.rs\n*** End Patch' } }, workspace))
      .toEqual(file('src/new.rs'));
    expect(toolFileTarget({ ...patch, arguments: { patch: '*** Begin Patch\n*** Delete File: gone\n*** End Patch' } },
      workspace)).toBeNull();
  });
  it('does not turn arbitrary tool output or failed reads into actions', () => {
    for (const change of [{ status: 'running' as const }, { isError: true }, { name: 'bash', diff },
      { arguments: { path: '/other/file' } }, { arguments: { path: '..\\escape' } }, { arguments: null }]) {
      expect(toolFileTarget({ ...read, ...change }, workspace)).toBeNull();
    }
  });
  it.each([
    ['@@ -37,2 +40,2 @@', ' unchanged\n-old\n+new\n', 41],
    ['@@ -37,3 +40,2 @@', ' before\n-old\n after\n', 41],
    ['@@ -37,2 +40 @@', ' before\n-old\n', 40],
    ['@@ -37 +40,0 @@', '-old\n', 40],
    ['@@ -37 +40 @@', ' unchanged\n', 10],
    ['@@ -37,2 +40,2 @@', '-old\n+incomplete\n', 10],
    ['@@ -37 +4294967296 @@', '-old\n+unsafe\n', 10],
  ] as const)('maps only complete manually chosen changes to a surviving line (%s)', (header, body, line) => {
    const entry: ReviewFile = { path: 'src/new.rs', status: 'renamed', additions: 2, deletions: 2,
      diff: diff + header + '\n' + body, binary: false, truncated: false };
    expect(reviewFileTarget(entry, workspace, { index: 1, count: 2, header })).toEqual(file(entry.path, line));
  });

  it('rejects stale hunk headers and indices, ambiguous patches, deleted paths and unsafe targets', () => {
    const header = '@@ -37 +40 @@';
    const entry: ReviewFile = { path: 'src/new.rs', status: 'renamed', additions: 2, deletions: 2,
      diff: diff + header + '\n-old\n+new\n', binary: false, truncated: false };
    const choice = { index: 1, count: 2, header };
    for (const change of [{ header: '@@ -2 +2 @@' }, { index: -1 }, { index: 1.5 }, { count: 3 }]) {
      expect(reviewFileTarget(entry, workspace, { ...choice, ...change })).toEqual(file(entry.path, 10));
    }
    expect(reviewFileTarget({ ...entry, diff: entry.diff + diff }, workspace, choice)).toEqual(file(entry.path, 10));
    expect(reviewFileTarget({ ...entry, path: 'src/other.rs' }, workspace, choice)).toEqual(file('src/other.rs', 10));
    expect(reviewFileTarget({ ...entry, status: 'deleted' }, workspace, choice)).toBeNull();
    expect(reviewFileTarget({ ...entry, path: '../escape' }, workspace, choice)).toBeNull();
  });

  it('derives Review Find positions from the exact new-side row and UTF-16 offset', () => {
    const entry: ReviewFile = { path: 'src/new.rs', old_path: 'src/old.rs', status: 'renamed',
      additions: 2, deletions: 3, binary: false, truncated: false,
      diff: diff + '@@ -41,2 +41,2 @@\n first\n-previous\n+🕊 middle middle\n@@ -50 +49,0 @@\n-gone\n' };
    const locate = reviewFindTargets(entry, workspace)!;
    const row = { file: entry, key: '0:1:2', side: 'new' as const, line: 42 };
    for (const start of [0, 3, 10]) {
      expect(locate({ row, start })).toEqual({ ...file(entry.path, 42), column: start + 1 });
    }
    expect(locate({ row: { ...row, key: '0:1:0', line: 41 }, start: 0 })).toEqual({ ...file(entry.path, 41), column: 1 });
    for (const start of [-1, 1, 1.5, 16, NaN, Infinity]) expect(locate({ row, start })).toBeNull();
    for (const change of [{ file: { ...entry } }, { key: '0:2:0', line: 50 }, { side: 'old' as const },
      { key: '0:1:1' }, { key: '0:1:00' }, { key: '0:1:2:3' }, { key: '1:1:2' }, { line: 2 }]) {
      expect(locate({ row: { ...row, ...change }, start: 3 })).toBeNull();
    }
    expect(reviewFileTarget(entry, workspace)).toEqual(file(entry.path, 10));
  });

  it('distinguishes an added file from a moved or unrelated old path', () => {
    const entry: ReviewFile = { path: 'src/added.rs', status: 'added', additions: 1, deletions: 0,
      diff: '--- /dev/null\n+++ b/src/added.rs\n@@ -0,0 +1 @@\n+hello\n', binary: false, truncated: false };
    const locate = reviewFindTargets(entry, workspace)!;
    expect(locate({ row: { key: '0:0:0', file: entry, side: 'new', line: 1 }, start: 1 }))
      .toEqual({ ...file(entry.path, 1), column: 2 });
    expect(reviewFindTargets({ ...entry, status: 'renamed' }, workspace)).toBeNull();
    expect(reviewFindTargets({ ...entry, status: 'modified' }, workspace)).toBeNull();
  });

  it('rejects incomplete, overlapping, misnamed and detached Review Find destinations', () => {
    const entry: ReviewFile = { path: 'src/new.rs', old_path: 'src/old.rs', status: 'renamed',
      additions: 1, deletions: 1, diff, binary: false, truncated: false };
    for (const change of [{ path: '../new.rs' }, { path: 'src/other.rs' }, { old_path: 'src/moved.rs' },
      { status: 'deleted' as const }, { truncated: true }, { binary: true }, { additions: 0 }, { deletions: 0 },
      { diff: diff + diff }, { diff: diff.replace('+9,2', '+9,3') }, { diff: diff.replace('+9,2', '+4294967295,2') },
      { diff: diff + '@@ -40 +10 @@\n-old\n+new\n', additions: 2, deletions: 2 }]) {
      expect(reviewFindTargets({ ...entry, ...change }, workspace)).toBeNull();
    }
  });

  it('opens only live workspace review paths and uses the new line number', () => {
    const entry: ReviewFile = { path: 'src/new.rs', status: 'renamed', additions: 1, deletions: 1,
      diff, binary: false, truncated: false };
    expect(reviewFileTarget(entry, workspace)).toEqual(file('src/new.rs', 10));
    expect(reviewFileTarget({ ...entry, status: 'deleted' }, workspace)).toBeNull();
    expect(reviewFileTarget({ ...entry, path: '../escape' }, workspace)).toBeNull();
  });
});
