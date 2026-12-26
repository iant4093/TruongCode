import { expect, it } from 'vitest';
import type { DefinitionLocation, PermissionRequest, WorkspaceFileContent } from '../contract';
import { definitionApproval, definitionPath, definitionPoint, definitionRows, verifiedDefinition } from '../lib/fileDefinition';
import { definitionError } from '../lib/fileOutline';
import { splitFileLines } from '../lib/files';

const workspace = 'C:\\Work';
const path = 'src/α.rs';
const content = 'a🦊b\r\n\r\ntext\n';
const lines = splitFileLines(content);
const source: WorkspaceFileContent = {
  path, name: 'α.rs', extension: 'rs', dir: 'src', language: 'Rust', content,
  size: new TextEncoder().encode(content).length, mtime_ms: 15, truncated: false, binary: false,
};
const row = (n: number): DefinitionLocation => ({
  id: 'aabbccdd-4455-4678-9393-' + String(n).padStart(12, '0'), path: 'src/other.rs', line: 1, column: n,
});

it('accepts a character in the exact logical line, in one-based UTF-16, without splitting surrogates', () => {
  expect(definitionPoint(lines, '1:2')).toEqual({ line: 1, column: 2 });
  expect(definitionPoint(lines, '1:4')).toEqual({ line: 1, column: 4 });
  for (const invalid of ['1:3', '1:5', '2:1', '4:1', '3:5', '0:1', '1:0', '01:-1', ' 1:1', '1:1 ', '2.4',
    '1:1\n', '1.5:2', '1:2:3', '3:9999999999999', '0x1:1', '+1:1', '1,2', '#1:2']) {
    expect(definitionPoint(lines, invalid), invalid).toBeNull();
  }
  const long = ['x'.repeat(8194)];
  expect(definitionPoint(long, '1:8193')).toEqual({ line: 1, column: 8193 });
  expect(definitionPoint(long, '1:8194')).toBeNull();
});

it('requires a bounded visible project label on this platform and rejects protected paths', () => {
  for (const project of ['/home/project', workspace, '\\\\?\\C:\\Work', '\\\\host\\share']) {
    expect(definitionPath(project, 'src/営業 notes/αγ.rs')).toBe(true);
    for (const value of ['.env', '.git/a.rs', '.secrets/a', '../private', 'src/../a.rs', 'src/./a.rs',
      'x//a', 'x/ y/a', 'x/other. /file', 'x/foo.', 'x/cred.PEM.js', 'x/AUTH.YML', 'Lpt7.rs',
      '/absolute', 'C:/Other/a.rs', 'file://foo', 's:1:2', 'x\\evil', 'a\u202e.rs', 'a\u0000b', 'X\uFFFD',
      'foo/node_modules/index.ts', 'f.docx', 'PDF.Pdf', 'table.xlsx', 'work.ods', 'x/known_hosts', '皮'.repeat(1400), 'a/'.repeat(128) + 'b']) {
      expect(definitionPath(project, value), value).toBe(false);
    }
  }
});

it('keeps only its exact normalized source or an eligible in-project destination behind Read', () => {
  const request: PermissionRequest = {
    id: row(1).id, session_id: 'one', action: 'read', target: 'C:/Work/' + path,
    description: 'Send the displayed source to its configured local language server to find definitions.',
  };
  const accepts = (override: Partial<PermissionRequest>) => definitionApproval({ ...request, ...override }, 'one', workspace, path);
  expect(accepts({})).toBe(true);
  expect(accepts({ session_id: 'two' })).toBe(false);
  expect(accepts({ action: 'edit' })).toBe(false);
  expect(accepts({ target: 'C:/Work/foo.rs' })).toBe(false);
  expect(accepts({ description: 'Read a file' })).toBe(false);
  const description = 'Read a local definition returned by the configured language server.';
  expect(accepts({ description, target: 'C:/Work/foo.rs' })).toBe(true);
  for (const target of ['C:/Work2/a', 'C:/Work/../a', 'C:/Work/.env', 'C:/Work/C:/Work/a', '/other']) {
    expect(accepts({ description, target })).toBe(false);
  }
});

it.each([
  ['implementation', 'implementations', 'implementation', 'an implementation'],
  ['references', 'references', 'reference', 'a reference'],
] as const)('matches source and destination prompts only for the active %s lookup', (kind, plural, singular, article) => {
  const request: PermissionRequest = {
    id: row(1).id, session_id: 'one', action: 'read', target: 'C:/Work/' + path,
    description: 'Send the displayed source to its configured local language server to find ' + plural + '.',
  };
  const target = {
    ...request, target: 'C:/Work/src/other.rs',
    description: 'Read a local ' + singular + ' returned by the configured language server.',
  };
  for (const allowed of [request, target]) {
    expect(definitionApproval(allowed, 'one', workspace, path, kind)).toBe(true);
    expect(definitionApproval(allowed, 'one', workspace, path)).toBe(false);
    const other = kind === 'implementation' ? 'references' : 'implementation';
    expect(definitionApproval(allowed, 'one', workspace, path, other)).toBe(false);
    for (const target of ['C:/Work2/other.rs', 'C:/Work/src/../.env', 'C:/Work/.env', '/other']) {
      expect(definitionApproval({ ...allowed, target }, 'one', workspace, path, kind)).toBe(false);
    }
  }
  const denied = 'Reading the source for ' + article + ' lookup was not approved.';
  const expired = 'The location changed or expired. Run the lookup again.';
  expect(definitionError(expired, kind)).toBe(expired);
  expect(definitionError(denied, kind)).toBe(denied);
  expect(definitionError(denied + ' /PRIVATE', kind)).not.toContain('PRIVATE');
});

it('projects only unique locations, validates same-file offsets and caps the full reply', () => {
  const parse = (locations: DefinitionLocation[]) => definitionRows({ locations, truncated: true }, workspace, path, lines);
  const all = Array.from({ length: 128 }, (_, index) => ({ ...row(index + 1), path: 'src/' + index % 8 + '.rs' }));
  expect(parse(all)).toEqual({ locations: all, truncated: true });
  expect(parse([...all, row(129)])).toBeNull();
  expect(parse([...all.slice(0, 8), row(9)])).toBeNull();
  expect(parse([row(1), { ...row(2), id: row(1).id }])).toBeNull();
  expect(parse([row(1), { ...row(2), column: 1 }])).toBeNull();
  expect(parse([{ ...row(3), path }])).toBeNull();
  expect(parse([{ ...row(4), path }])?.locations).toEqual([{ ...row(4), path }]);
  const expanded = { ...row(2), extra: '/private' };
  expect(parse([expanded])?.locations).toEqual([row(2)]);
  for (const change of [{ id: 'untrusted' }, { id: '00000000-0000-0000-0000-000000000000' },
    { path: '/outside' }, { path: 'secrets/' }, { line: -1 }, { line: Number.MAX_SAFE_INTEGER },
    { column: Number.NaN }, { column: 0 }, { column: 8194 }]) {
    expect(parse([row(1), { ...row(2), ...change }])).toBeNull();
  }
});

it('accepts only a matching complete fresh text snapshot at the reviewed character', () => {
  const location = row(4);
  const target = { ...source, path: location.path, name: 'other.rs' };
  const check = (file: WorkspaceFileContent, row = location, line = 1, column = 4) =>
    verifiedDefinition({ file, line, column }, source, row, workspace);
  expect(check(target)).toEqual({ file: target, line: 1, column: 4 });
  expect(check(target, location, 2)).toBeNull();
  expect(check(target, { ...location, column: 3 }, 1, 3)).toBeNull();
  expect(check(source, { ...location, path })).not.toBeNull();
  expect(check({ ...source, content: content.replace('b', 'c') }, { ...location, path })).toBeNull();
  expect(check({ ...source, mtime_ms: 16 }, { ...location, path })).toBeNull();
  for (const change of [
    { path: 'src/foo.rs' }, { name: 'alpha.rs' }, { dir: '' }, { binary: true }, { truncated: true },
    { size: 0 }, { content: 'truncated' }, { outline_ticket: 'x' }, { language: 'x\ny' },
    { extension: 'pdf' }, { mtime_ms: Number.NaN },
  ]) expect(check({ ...target, ...change })).toBeNull();
});

it('never echoes free-form failures or private filenames', () => {
  const stale = 'The definition changed or expired. Find definitions again.';
  expect(definitionError(stale)).toBe(stale);
  expect(definitionError(stale + ' /PRIVATE')).not.toContain('PRIVATE');
  expect(definitionError(new Error('/PRIVATE'))).not.toContain('PRIVATE');
});
