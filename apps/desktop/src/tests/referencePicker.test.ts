import { expect, it } from 'vitest';
import type { LocalReference, LocalReferenceList } from '../contract';
import { filterReferences, referenceError, validReferenceName, visibleReferences } from '../lib/referencePicker';

const docs: LocalReference = { name: 'docs', scope: 'project', description: 'Handbook' };
const design: LocalReference = { name: '设计', scope: 'global', description: null };

it('uses exact UTF-8 names with no normalization, whitespace, path syntax or invisible characters', () => {
  for (const name of ['x', '_local', 'docs.2-beta', '設計', 'e'.repeat(80), 'é'.repeat(40)]) {
    expect(validReferenceName(name)).toBe(true);
  }
  for (const name of ['', ' docs', 'docs ', '.root', '-local', 'a/b', 'd\\x', 'd:x', 'a b', 'é'.repeat(41),
    'x'.repeat(81), 'docs\u202e', 'docs\u200b', 'Docs\u034f', 'Docs\u0000', 'a\n']) {
    expect(validReferenceName(name)).toBe(false);
  }
});

it('searches only public labels, scopes and safe descriptions without case-sensitive surprises', () => {
  const rows = [docs, design];
  expect(filterReferences(rows, '')).toBe(rows);
  expect(filterReferences(rows, '  handbook ')).toEqual([docs]);
  expect(filterReferences(rows, 'PROJECT')).toEqual([docs]);
  expect(filterReferences(rows, '设计')).toEqual([design]);
  expect(filterReferences(rows, 'global')).toEqual([design]);
  expect(filterReferences(rows, 'hidden')).toEqual([]);
});

it('keeps only plain labels and excludes path-like descriptions from matching', () => {
  for (const description of ['/private/secret', 'C:\\secret', '<b>fake</b>', 'https://private.example',
    'wrong\u2066source', 'data:text', 'a\nb', 'A'.repeat(513), '界'.repeat(171)]) {
    const result = visibleReferences({ references: [{ ...docs, description }], omitted: 0 });
    expect(result?.references).toEqual([{ ...docs, description: null }]);
  }
  expect(visibleReferences({ references: [docs, design], omitted: 3 }))
    .toEqual({ references: [docs, design], omitted: 3 });
});

it('fails closed for malformed native catalogs instead of guessing a source', () => {
  for (const list of [null, {}, { references: [], omitted: -1 }, { references: [], omitted: NaN },
    { references: [docs, { ...docs, scope: 'global' }], omitted: 0 },
    { references: [null], omitted: 0 }, { references: [{ ...docs, name: '../x' }], omitted: 0 },
    { references: [{ ...docs, path: '/secret' }], omitted: 0 },
    { references: [{ ...docs, hidden: true }], omitted: 0 },
    { references: [{ ...docs, scope: 'workspace' }], omitted: 0 },
    { references: Array.from({ length: 513 }, (_, index) => ({ ...docs, name: 'name' + index })), omitted: 0 }]) {
    expect(visibleReferences(list as LocalReferenceList)).toBeNull();
  }
  expect(referenceError(new Error('untrusted secret'))).not.toContain('untrusted');
  expect(referenceError('untrusted secret')).not.toContain('secret');
  expect(referenceError('Choose a readable file or folder inside the reference.'))
    .toBe('Choose a readable file or folder inside the reference.');
});
