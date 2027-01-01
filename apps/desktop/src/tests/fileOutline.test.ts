import { expect, it } from 'vitest';
import type { FileSymbols, PermissionRequest, WorkspaceFileContent } from '../contract';
import { definitionError, fileOutline, outlineError, outlineReadApproval, validOutlineTicket } from '../lib/fileOutline';

const content = 'class Example {\r\nα🕊z\r\nlast\n';
const file: WorkspaceFileContent = {
  path: 'src/x.ts', name: 'x.ts', dir: 'src', extension: 'ts', language: 'TypeScript',
  content, binary: false, truncated: false, mtime_ms: 7, size: new TextEncoder().encode(content).length,
};
const row = { name: 'Exemple', kind: 'class', depth: 0, line: 1, column: 7, end_line: 3 };
const child = { name: '函数', kind: 'method', depth: 1, line: 2, column: 4, end_line: 2 };
const outline = (symbols = [row, child], truncated = false) => ({ symbols, truncated });

it('keeps bounded display fields in traversal order with one-based UTF-16 positions and no server actions', () => {
  const dangerous = { ...row, path: '/elsewhere', uri: 'file:///private', command: 'invoke' };
  const actual = fileOutline(outline([dangerous, child]), file);
  expect(actual).toEqual(outline());
  expect(actual?.symbols[0]).not.toBe(dangerous);
  expect(fileOutline(outline([], true), file)).toEqual(outline([], true));
  const many = outline(Array(128).fill({ ...row, name: '🌒'.repeat(48) }), true);
  expect(fileOutline(many, file)).toEqual(many);
  expect(fileOutline(outline(Array(129).fill(row)), file)).toBeNull();
  const eol = outline([{ ...row, line: 3, column: 5 }]);
  expect(fileOutline(eol, file)).toEqual(eol);
});

it('refuses split surrogates, invented rows, overflow, invalid kinds, names and hidden controls', () => {
  for (const fields of [
    { line: 0 }, { line: -1 }, { line: 1.5 }, { line: 4 }, { line: NaN }, { line: 2 ** 54 },
    { end_line: 1 }, { end_line: 4 }, { column: 0 }, { column: 3 }, { column: 6 }, { column: Infinity },
    { kind: 'Class' }, { kind: 'script' }, { kind: null }, { depth: -1 }, { depth: 2 },
    { name: '' }, { name: ' ' }, { name: 'name ' }, { name: '\u200b' }, { name: '\u202e' },
    { name: 'x\n' }, { name: '\ud800' }, { name: '🌒'.repeat(49) }, { name: null },
  ]) {
    const reply = { symbols: [row, { ...child, ...fields }], truncated: false } as FileSymbols;
    expect(fileOutline(reply, file)).toBeNull();
  }
  for (const malformed of [null, [], {}, { symbols: [] }, { symbols: [null], truncated: true }]) {
    expect(fileOutline(malformed as unknown as FileSymbols, file)).toBeNull();
  }
  const deep = outline(Array.from({ length: 18 }, (_, depth) => ({ ...row, depth })));
  expect(fileOutline(deep, file)).toBeNull();
  expect(fileOutline(outline([child]), file)).toBeNull();
});

it('only recognizes the current session’s own local server approval with an exact target', () => {
  const request: PermissionRequest = {
    session_id: 'owner', id: 'one', action: 'read', target: 'C:/repo/src/x.ts',
    description: 'Send the displayed source to its configured local language server to list symbols.',
  };
  expect(outlineReadApproval(request, 'owner', 'C:\\repo\\', file.path)).toBe(true);
  expect(outlineReadApproval({ ...request, target: '/src/x.ts' }, 'owner', '/', file.path)).toBe(true);
  for (const changes of [
    { action: 'edit' as const }, { target: 'src/x.ts' }, { target: 'C:/repo/src/X.ts' },
    { target: 'C:/other/src/x.ts' }, { session_id: 'other' }, { description: 'Read file' },
  ]) expect(outlineReadApproval({ ...request, ...changes }, 'owner', 'C:/repo', file.path)).toBe(false);
});

it('validates opaque tickets and allowlists only fixed native errors', () => {
  expect(validOutlineTicket('82fc1735-5f24-4b1c-9439-4703b2619d07')).toBe(true);
  for (const ticket of [null, {}, '', 'bad', '00000000-0000-0000-0000-000000000000', '../workspace']) {
    expect(validOutlineTicket(ticket)).toBe(false);
  }
  const refused = 'Reading this file for a symbol lookup was not approved.';
  expect(outlineError(refused)).toBe(refused);
  for (const reason of [refused + ' PRIVATE', new Error('PRIVATE'), { toString: () => 'PRIVATE' }]) {
    expect(outlineError(reason)).toBe('Could not load file symbols. Refresh this file and try again.');
  }
});

it('offers manual startup recovery only for a recognized language server failure', () => {
  const reason = 'The configured language server is unavailable.';
  expect(outlineError(reason)).toContain('“Load file symbols”');
  for (const [kind, action] of [
    ['definition', 'Find definitions'], ['references', 'Find references'], ['implementation', 'Find implementations'],
  ] as const) {
    expect(definitionError(reason, kind)).toContain('“' + action + '”');
    expect(definitionError(reason + '/private', kind)).not.toMatch(/private|installed/);
    expect(definitionError('The language server did not respond in time.', kind)).not.toContain('installed');
  }
  expect(outlineError(reason + '/private')).not.toMatch(/private|installed/);
  expect(outlineError('Reading this file for a symbol lookup was not approved.')).not.toContain('installed');
});
