import { expect, it } from 'vitest';
import type { LocalReference, LocalReferenceList, ReadLocalContext } from '../contract';
import {
  filterReferences, matchesReferenceLines, referenceError, referenceLines, validReferenceName, visibleReferences,
} from '../lib/referencePicker';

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

it('parses closed one-based ASCII line selections with a canonical native suffix', () => {
  expect(referenceLines('7')).toEqual({ first: 7, last: 7, suffix: '#7' });
  expect(referenceLines('#7-7')).toEqual(referenceLines('7'));
  expect(referenceLines('7-12')).toEqual({ first: 7, last: 12, suffix: '#7-12' });
  expect(referenceLines('#1048377-1048576')).toEqual({ first: 1048377, last: 1048576, suffix: '#1048377-1048576' });
  for (const input of ['', ' ', '#', '#0', '01', '#01-2', '1-02', '2-', '-2', '#4-3', '#2--4', '#1-201', '2-202',
    '1048577', '1048576-1048577', '1-18446744073709551616', '7-8#9', '1#2', '##3', '#١', '７', '+3', '2.0',
    ' 1', '3 ', '3\n', '3\u200b', '3–4', 'notes.md#3', 'file/notes.md#3', '7:9']) {
    expect(referenceLines(input), input).toBeNull();
  }
});

it('requires a verified numbered excerpt and rejects whole-file or mismatched native replies', () => {
  const selection = referenceLines('#7-9')!;
  const file = (data: string, name = '画面.md#7-9'): ReadLocalContext => ({
    name, data, size: new TextEncoder().encode(data).length, media_type: 'text/plain',
  });
  const data = '7: α β\n8: \n9: \t/command\n';
  const valid = file(data);
  expect(matchesReferenceLines(valid, selection)).toBe(true);
  const full = Array.from({ length: 200 }, (_, i) => (i + 1) + ': \n').join('');
  expect(matchesReferenceLines(file(full, 'notes#1-200'), referenceLines('1-200')!)).toBe(true);
  for (const bad of [
    null, {}, file(data, 'plain.md'), file(data, 'name#7-9#7-9'), file(data, 'notes#7-8'), file(data, '#7-9'),
    file(data, '../secret#7-9'), file(data, 'C:secret#7-9'), file('Whole text'), file(data + '\n'),
    file(data.slice(0, -1)), file('7: first\n8: next\n'), file('7: first\n7: next\n9: last\n'),
    file('7: \u200b\n8: next\n9: last\n'), file('7: \r\n8: next\n9: last\n'), file('7: a\n8: b\n9: c\n10: d\n'),
    file('7: ' + '字'.repeat(5500) + '\n8: next\n9: last\n'), { ...valid, size: data.length },
    { ...valid, path: '/private' }, { ...valid, media_type: 'text/x-directory-list' },
  ]) expect(matchesReferenceLines(bad as ReadLocalContext, selection)).toBe(false);
});

it('only relays the known native range errors without any file or folder detail', () => {
  for (const message of [
    'Choose up to 200 lines and 16 KiB from a file up to 1 MiB.',
    'These lines are outside the file. Check the range.',
    'Use NAME/file#7 or NAME/file#7-12 with up to 200 lines.',
    'Choose a text file for a line selection.',
  ]) {
    expect(referenceError(message)).toBe(message);
    expect(referenceError(message + ' /private')).not.toContain('/private');
  }
});
