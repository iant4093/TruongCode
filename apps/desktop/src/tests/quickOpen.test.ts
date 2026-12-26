import { expect, it } from 'vitest';
import { changeFileTabs, type FileTabs } from '../lib/fileTabs';
import { matchFileTabs, nextQuickOpenScope, quickMentionPath } from '../lib/quickOpen';

const files: FileTabs = {
  workspace: 'C:/demo', root: 'session',
  paths: ['guide', 'guide#L7', 'src/App.tsx', 'lib/App.tsx', 'App.tsx', 'docs/Guide.md', 'src/私の文書.md', 'docs/Café.ts'],
  active: 'src/App.tsx',
  closed: ['a/b.ts', 'a/c.ts', 'docs/old/App.tsx', 'a/d.ts'],
};
const paths = (query: string) => matchFileTabs(files, 'open', query).matches.map((row) => row.path);

it('requires an unambiguous visible workspace match before inserting a path', () => {
  const row = { name: 'Guide.md', dir: 'src', path: 'src/Guide.md' };
  expect(quickMentionPath(files.workspace, 'workspace', row, [{ ...row }])).toBe(row.path);
  for (const rows of [[], [row, row], [{ ...row, dir: 'other' }], [{ ...row, name: 'guide.md' }]]) {
    expect(quickMentionPath(files.workspace, 'workspace', row, rows)).toBeNull();
  }
  for (const name of ['.env', 'a:b', 'secret.key', 'file\u202emd']) {
    const file = { name, dir: 'src', path: 'src/' + name };
    expect(quickMentionPath(files.workspace, 'workspace', file, [file])).toBeNull();
  }
  expect(quickMentionPath(undefined, 'workspace', row, [row])).toBeNull();
  expect(quickMentionPath(files.workspace, 'closed', row, [row])).toBeNull();
});

it('keeps active first, resolves exact names above other matches and filters full paths by all terms', () => {
  expect(paths('')).toEqual([files.active, ...files.paths.filter((path) => path !== files.active)]);
  expect(paths('App.tsx')).toEqual(['App.tsx', 'src/App.tsx', 'lib/App.tsx']);
  expect(paths('tsx lib')).toEqual(['lib/App.tsx']);
  expect(paths('文書 src')).toEqual(['src/私の文書.md']);
  expect(paths('CAFE\u0301')).toEqual(['docs/Café.ts']);
  expect(paths('App.tsx elsewhere')).toEqual([]);
  expect(matchFileTabs(files, 'open', '.\\lib\\App.tsx:19')).toMatchObject({
    query: 'lib/App.tsx', line: 19, matches: [{ name: 'App.tsx', dir: 'lib', path: 'lib/App.tsx' }],
  });
});

it('prioritizes a literal suffix and allows jumping within that file, including line zero and overflow', () => {
  const target = (query: string) => matchFileTabs(files, 'open', query);
  expect(target('guide#L7').line).toBeUndefined();
  expect(paths('guide#L7')).toEqual(['guide#L7']);
  expect(target('guide#L7:4').line).toBe(4);
  expect(paths('guide#L7:4')).toEqual(['guide#L7']);
  expect(target('src/App.tsx#L0').line).toBe(1);
  expect(target('src/App.tsx#L4294967296').line).toBeUndefined();
  expect(paths('src/App.tsx#L4294967296')).toEqual([]);
});

it('selects one older file without consuming newer history and drops unsafe or duplicate names', () => {
  const dirty = { ...files, closed: [
    '../outside', 'C:/not-here', '/tmp/no', 'bad\0name', 'src/App.tsx', ...files.closed, files.closed[0],
  ] };
  expect(matchFileTabs(dirty, 'closed', '').matches.map((row) => row.path)).toEqual(files.closed);
  const selected = matchFileTabs(dirty, 'closed', 'old app:2');
  expect(selected.line).toBe(2);
  expect(selected.matches).toEqual([{ path: 'docs/old/App.tsx', dir: 'docs/old', name: 'App.tsx' }]);
  const after = changeFileTabs(files, { type: 'open', path: selected.matches[0].path });
  expect(after.closed).toEqual(['a/b.ts', 'a/c.ts', 'a/d.ts']);
  expect(changeFileTabs(after, { type: 'reopen' }).active).toBe('a/b.ts');
});

it('wraps through all three scopes in both directions', () => {
  expect(nextQuickOpenScope('workspace', true)).toBe('closed');
  expect(nextQuickOpenScope('closed', true)).toBe('open');
  expect(nextQuickOpenScope('open', true)).toBe('workspace');
  expect(nextQuickOpenScope('workspace', false)).toBe('open');
  expect(nextQuickOpenScope('open', false)).toBe('closed');
  expect(nextQuickOpenScope('closed', false)).toBe('workspace');
});
