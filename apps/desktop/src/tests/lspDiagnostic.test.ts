import { describe, expect, it } from 'vitest';
import type { LspDiagnostic, WorkspaceFileContent } from '../contract';
import {
  DIAGNOSTIC_FILES, DIAGNOSTIC_ROWS, diagnosticFile, diagnosticLocation, diagnosticSource, updateDiagnostics,
} from '../lib/lspDiagnostic';

const root = '/Users/local/Project';
const report = root + '/src/prompt.ts';
const row: LspDiagnostic = {
  path: report, line: 2, column: 3, message: 'Unexpected token', severity: 'error',
};

describe('Inspector diagnostic paths', () => {
  it.each([
    [root, report, 'src/prompt.ts'],
    [root + '/', 'src/設計 file🧑.rs', 'src/設計 file🧑.rs'],
    ['/', '/src/demo', 'src/demo'],
    ['C:/', 'C:/src/f', 'src/f'],
    ['C:/Code', '\\\\?\\c:\\code\\a\\b.rs', 'a/b.rs'],
    ['\\\\?\\D:\\Demo', 'd:/demo/main.rs', 'main.rs'],
    ['//Server/Share', '\\\\?\\UNC\\Server\\Share\\src\\test.ts', 'src/test.ts'],
    ['//?/UNC/host/folder/demo', '\\\\host\\Folder\\Demo\\read me', 'read me'],
  ])('uses the exact relative path within %s for %s', (workspace, path, expected) => {
    expect(diagnosticFile(workspace, path)).toBe(expected);
  });

  it.each([
    [root, root], [root, root + '/'], [root, root + '-copy/a'], [root, root.toLowerCase() + '/x'],
    [root, 'src/../docs'], [root, './src/a'], [root, 'a/b/'], [root, 'a//b'], [root, 'x:y'],
    [root, 'file:///etc/hosts'], [root, 'https://user:pass@example.test/a'], [root, 'a\\b'],
    [root, '/elsewhere/test'], [root, 'src/\u202e.ts'], [root, 'src/\r\n.txt'],
    ['//host/share', '//other/share/src/file'], ['//host/share', '//host/share2/a.ts'],
    ['//host/share', '\\\\?\\GLOBALROOT\\Device\\HarddiskVolume1\\a.ts'],
    ['C:/project', 'C:drive-relative'], ['C:/project', 'D:/project/src/a.ts'],
    ['C:/project', '//./C:/project/src/file'], ['C:/project', 'C:/project/src/./a'],
    ['C:/project', 'con.txt'], ['C:/project', 'C:/project/x. /a.ts'],
    ['C:/project', 'C:/project/src/test.rs:stream'], ['C:/project', '..\\demo'],
    ['', 'file.ts'], ['relative', 'file.ts'], [root, 'a'.repeat(4097)],
  ])('rejects an ambiguous or external location under %s for %s', (workspace, path) => {
    expect(diagnosticFile(workspace, path)).toBeNull();
  });

  it('requires a current issue object and matching file from the same report', () => {
    const reports = updateDiagnostics({}, report, [row, { ...row, path: root + '/a.ts' }]);
    const target = { report, row: reports[report]![0]! };
    expect(diagnosticLocation(root, reports, target)).toEqual({ path: 'src/prompt.ts', line: 2, column: 3 });
    expect(diagnosticLocation(root, reports, { report, row: reports[report]![1]! })).toBeNull();
    expect(diagnosticLocation(root, updateDiagnostics(reports, report, [row]), target)).toBeNull();
    expect(diagnosticLocation(root, updateDiagnostics(reports, report, []), target)).toBeNull();
    expect(diagnosticLocation('/other', reports, target)).toBeNull();
  });

  it('limits live files, rows, scan work and language server text without retaining terminal controls or paths', () => {
    const inputs = Array.from({ length: 400 }, () => ({
      ...row, message: 'Error\r\nin C:\\PRIVATE\\My Code\\a.rs', source: '/PRIVATE/file', code: 'a'.repeat(2048),
    }));
    const reports = updateDiagnostics({}, report, inputs);
    expect(reports[report]).toHaveLength(DIAGNOSTIC_ROWS);
    expect(reports[report]![0]!.message).toEqual('Error in [path omitted]');
    expect(reports[report]![0]!.code).toHaveLength(49);
    expect(JSON.stringify(reports)).not.toContain('PRIVATE');
    const invalid = [
      { ...row, line: 0 }, { ...row, column: 1.5 }, { ...row, line: 0x1_0000_0000 },
      { ...row, message: ' ' }, { ...row, column: NaN },
    ];
    expect(updateDiagnostics(reports, report, invalid)[report]).toEqual([]);
    const many = Array.from({ length: 256 }, () => invalid[0]!);
    expect(updateDiagnostics(reports, report, [...many, row])[report]).toEqual([]);
    let next = reports;
    for (let i = 0; i < DIAGNOSTIC_FILES; i++) {
      const path = root + '/' + i;
      next = updateDiagnostics(next, path, [{ ...row, path }]);
    }
    expect(Object.keys(next)).toHaveLength(DIAGNOSTIC_FILES);
    expect(next[report]).toBeUndefined();
  });

  it('accepts one-based UTF-16 positions including end of line, rejects missing, partial or non-source targets', async () => {
    const file: WorkspaceFileContent = {
      path: 'src/prompt.ts', name: 'prompt.ts', dir: 'src', language: null, extension: 'ts',
      size: 24, mtime_ms: 1, truncated: false, binary: false, content: 'fn()\r\nA😀B',
    };
    for (const column of [1, 2, 3, 4, 5]) {
      expect(await diagnosticSource(file, file.path, { ...row, column })).toBe(true);
    }
    expect(await diagnosticSource(file, file.path, { ...row, column: 6 })).toBe(false);
    expect(await diagnosticSource(file, file.path, { ...row, line: 3 })).toBe(false);
    expect(await diagnosticSource(file, 'other.ts', row)).toBe(false);
    for (const change of [{ binary: true }, { truncated: true }, { extension: 'pdf' }, { extension: 'png' }]) {
      expect(await diagnosticSource({ ...file, ...change }, file.path, row)).toBe(false);
    }
  });
});
