import { describe, expect, it } from 'vitest';
import type { ReviewFile } from '../contract';
import { fileTargetLabel, replyTarget, reviewFileTarget, toolFileTarget } from '../lib/fileNavigation';

const workspace = '/work/demo';
const file = (path: string, line?: number) => ({ kind: 'file', path, ...(line ? { line } : {}) });
const diff = '--- a/src/old.rs\n+++ b/src/new.rs\n@@ -9,2 +9,2 @@\n first\n-old\n+new\n';

describe('transcript link destinations', () => {
  it.each([
    ['src/lib.rs:24', 'src/lib.rs', 24],
    ['./src/lib.rs#L24-L40', 'src/lib.rs', 24],
    ['src\\main.rs:7-11', 'src/main.rs', 7],
    ['/work/demo/src/hello%20world.rs#L1', 'src/hello world.rs', 1],
    ['file:///work/demo/%C3%A9%23%25.md:7', 'é#%.md', 7],
    ['file://localhost/work/demo/file.md', 'file.md', undefined],
    ['README.md', 'README.md', undefined],
  ] as const)('routes %s inside the current workspace', (href, path, line) => {
    expect(replyTarget(href, workspace)).toEqual(file(path, line));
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
  it('opens only live workspace review paths and uses the new line number', () => {
    const entry: ReviewFile = { path: 'src/new.rs', status: 'renamed', additions: 1, deletions: 1,
      diff, binary: false, truncated: false };
    expect(reviewFileTarget(entry, workspace)).toEqual(file('src/new.rs', 10));
    expect(reviewFileTarget({ ...entry, status: 'deleted' }, workspace)).toBeNull();
    expect(reviewFileTarget({ ...entry, path: '../escape' }, workspace)).toBeNull();
  });
});
