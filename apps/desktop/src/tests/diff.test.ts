import { describe, expect, it } from 'vitest';
import {
  alignHunk,
  buildSideBySide,
  diffFileKind,
  diffFileLabel,
  hasDiffContent,
  parseUnifiedDiff,
} from '../lib/diff';

const MODIFY_DIFF = [
  '--- a/src/lib.rs',
  '+++ b/src/lib.rs',
  '@@ -1,3 +1,3 @@ fn main()',
  ' use std::io;',
  '-let answer = 41;',
  '+let answer = 42;',
  ' println!("{answer}");',
  '',
].join('\n');

describe('parseUnifiedDiff', () => {
  it('parses headers, hunks, line numbers and context/add/remove kinds', () => {
    const files = parseUnifiedDiff(MODIFY_DIFF);
    expect(files).toHaveLength(1);
    const file = files[0];
    expect(file.oldPath).toBe('src/lib.rs');
    expect(file.newPath).toBe('src/lib.rs');
    expect(file.additions).toBe(1);
    expect(file.deletions).toBe(1);
    expect(file.hunks).toHaveLength(1);

    const hunk = file.hunks[0];
    expect(hunk.header).toBe('@@ -1,3 +1,3 @@ fn main()');
    expect(hunk.section).toBe('fn main()');
    expect(hunk.oldStart).toBe(1);
    expect(hunk.oldCount).toBe(3);
    expect(hunk.newStart).toBe(1);
    expect(hunk.newCount).toBe(3);
    expect(hunk.lines).toEqual([
      { kind: 'context', text: 'use std::io;', oldLine: 1, newLine: 1, noNewline: false },
      { kind: 'remove', text: 'let answer = 41;', oldLine: 2, newLine: null, noNewline: false },
      { kind: 'add', text: 'let answer = 42;', oldLine: null, newLine: 2, noNewline: false },
      {
        kind: 'context',
        text: 'println!("{answer}");',
        oldLine: 3,
        newLine: 3,
        noNewline: false,
      },
    ]);
  });

  it('defaults a missing ,count to 1', () => {
    const diff = ['--- a/a.txt', '+++ b/a.txt', '@@ -1 +1 @@', '-old', '+new'].join('\n');
    const [file] = parseUnifiedDiff(diff);
    expect(file.hunks[0]).toMatchObject({ oldStart: 1, oldCount: 1, newStart: 1, newCount: 1 });
    expect(file.hunks[0].lines).toHaveLength(2);
  });

  it('parses multiple hunks and multiple files (apply_patch style)', () => {
    const diff = [
      '--- a/src/a.rs',
      '+++ b/src/a.rs',
      '@@ -1,3 +1,3 @@',
      ' one',
      '-two',
      '+TWO',
      ' three',
      '@@ -10,3 +10,4 @@ fn later()',
      ' ten',
      '+eleven',
      ' eleven',
      ' twelve',
      '--- /dev/null',
      '+++ b/src/new.rs',
      '@@ -0,0 +1,2 @@',
      '+new one',
      '+new two',
      '',
    ].join('\n');
    const files = parseUnifiedDiff(diff);
    expect(files).toHaveLength(2);
    expect(files[0].hunks).toHaveLength(2);
    expect(files[0].hunks[1].header).toBe('@@ -10,3 +10,4 @@ fn later()');
    expect(files[0].hunks[1].section).toBe('fn later()');
    expect(files[0].hunks[1].lines.map((line) => line.kind)).toEqual([
      'context',
      'add',
      'context',
      'context',
    ]);
    expect(files[0].hunks[1].lines[1].newLine).toBe(11);
    expect(files[1].oldPath).toBeNull();
    expect(files[1].newPath).toBe('src/new.rs');
    expect(files[1].additions).toBe(2);
    expect(files[1].deletions).toBe(0);
    expect(files[1].hunks[0].oldStart).toBe(0);
  });

  it('tracks \'\\ No newline at end of file\' markers on removals, additions and context', () => {
    const diff = [
      '--- a/a.txt',
      '+++ b/a.txt',
      '@@ -1,2 +1,2 @@',
      '-old line',
      '\\ No newline at end of file',
      '+new line',
      '\\ No newline at end of file',
      ' tail',
      '\\ No newline at end of file',
      '',
    ].join('\n');
    const [file] = parseUnifiedDiff(diff);
    expect(file.hunks[0].lines).toEqual([
      { kind: 'remove', text: 'old line', oldLine: 1, newLine: null, noNewline: true },
      { kind: 'add', text: 'new line', oldLine: null, newLine: 1, noNewline: true },
      { kind: 'context', text: 'tail', oldLine: 2, newLine: 2, noNewline: true },
    ]);
  });

  it('keeps a trailing no-newline marker when the hunk counts are already satisfied', () => {
    const diff = ['--- a/a', '+++ b/a', '@@ -1 +1 @@', '-a', '+b', '\\ No newline at end of file', ''].join(
      '\n',
    );
    const [file] = parseUnifiedDiff(diff);
    expect(file.hunks[0].lines[1]).toMatchObject({ kind: 'add', text: 'b', noNewline: true });
  });

  it('handles created and deleted files including header-only empty files', () => {
    const created = ['--- /dev/null', '+++ b/empty.txt', ''].join('\n');
    const files = parseUnifiedDiff(created);
    expect(files).toHaveLength(1);
    expect(files[0].oldPath).toBeNull();
    expect(files[0].newPath).toBe('empty.txt');
    expect(files[0].hunks).toHaveLength(0);
    expect(diffFileKind(files[0])).toBe('created');
    expect(diffFileLabel(files[0])).toBe('empty.txt');

    const deleted = ['--- a/gone.txt', '+++ /dev/null', ''].join('\n');
    const [gone] = parseUnifiedDiff(deleted);
    expect(gone.oldPath).toBe('gone.txt');
    expect(gone.newPath).toBeNull();
    expect(diffFileKind(gone)).toBe('deleted');
    expect(diffFileLabel(gone)).toBe('gone.txt');
  });

  it('strips timestamps, quoting and CRLF line endings', () => {
    const diff =
      '--- "a/path with spaces/file.txt"\t2026-12-14 00:00:00\r\n' +
      '+++ b/path with spaces/file.txt\t2026-12-14 00:00:01\r\n' +
      '@@ -1 +1 @@\r\n' +
      '-a\r\n' +
      '+b\r\n';
    const [file] = parseUnifiedDiff(diff);
    expect(file.oldPath).toBe('path with spaces/file.txt');
    expect(file.newPath).toBe('path with spaces/file.txt');
    expect(file.hunks[0].lines.map((line) => line.text)).toEqual(['a', 'b']);
    expect(diffFileKind(file)).toBe('modified');
  });

  it('distinguishes an EOF terminator from a real empty context row in an incomplete hunk', () => {
    for (const eol of ['\n', '\r\n']) {
      const changes = ['@@ -10,2 +8,2 @@', '-first', '+second'];
      const lines = (tail: string[]) =>
        parseUnifiedDiff([...changes, ...tail].join(eol))[0]!.hunks[0]!.lines;
      const expected = [
        { kind: 'remove', text: 'first', oldLine: 10, newLine: null, noNewline: false },
        { kind: 'add', text: 'second', oldLine: null, newLine: 8, noNewline: false },
      ];
      const blank = { kind: 'context', text: '', oldLine: 11, newLine: 9, noNewline: false };
      expect(lines([])).toEqual(expected);
      expect(lines([''])).toEqual(expected);
      expect(lines(['', ''])).toEqual([...expected, blank]);
      expect(lines([' ', ''])).toEqual([...expected, blank]);
      expect(lines([' '])).toEqual([...expected, blank]);
      expect(lines(['\\ No newline at end of file', ''])).toEqual([
        expected[0], { ...expected[1], noNewline: true },
      ]);
    }
  });

  it('accepts headerless hunks and unmarked empty context lines', () => {
    const diff = ['@@ -1,4 +1,4 @@', ' first', '', '-middle', '+changed', ' last', ''].join('\n');
    const [file] = parseUnifiedDiff(diff);
    expect(file.oldPath).toBeNull();
    expect(file.newPath).toBeNull();
    expect(file.hunks[0].lines).toEqual([
      { kind: 'context', text: 'first', oldLine: 1, newLine: 1, noNewline: false },
      { kind: 'context', text: '', oldLine: 2, newLine: 2, noNewline: false },
      { kind: 'remove', text: 'middle', oldLine: 3, newLine: null, noNewline: false },
      { kind: 'add', text: 'changed', oldLine: null, newLine: 3, noNewline: false },
      { kind: 'context', text: 'last', oldLine: 4, newLine: 4, noNewline: false },
    ]);
  });

  it('skips git preamble lines and returns [] for empty/garbage input', () => {
    const diff = [
      'diff --git a/x.rs b/x.rs',
      'index 1234567..89abcde 100644',
      '--- a/x.rs',
      '+++ b/x.rs',
      '@@ -1 +1 @@',
      '-x',
      '+y',
      '',
    ].join('\n');
    expect(parseUnifiedDiff(diff)).toHaveLength(1);
    expect(parseUnifiedDiff('')).toEqual([]);
    expect(parseUnifiedDiff('not a diff at all')).toEqual([]);
    expect(hasDiffContent('')).toBe(false);
    expect(hasDiffContent('  ')).toBe(false);
    expect(hasDiffContent('@@ -1 +1 @@')).toBe(true);
  });
});

describe('alignHunk / buildSideBySide', () => {
  it('pairs context lines and change blocks into aligned rows', () => {
    const [file] = buildSideBySide(MODIFY_DIFF);
    expect(file.hunks).toHaveLength(1);
    expect(file.hunks[0].rows).toEqual([
      {
        kind: 'context',
        old: { lineNumber: 1, text: 'use std::io;', kind: 'context', noNewline: false },
        new: { lineNumber: 1, text: 'use std::io;', kind: 'context', noNewline: false },
      },
      {
        kind: 'change',
        old: { lineNumber: 2, text: 'let answer = 41;', kind: 'remove', noNewline: false },
        new: { lineNumber: 2, text: 'let answer = 42;', kind: 'add', noNewline: false },
      },
      {
        kind: 'context',
        old: { lineNumber: 3, text: 'println!("{answer}");', kind: 'context', noNewline: false },
        new: { lineNumber: 3, text: 'println!("{answer}");', kind: 'context', noNewline: false },
      },
    ]);
  });

  it('pairs unequal change runs and leaves the shorter side empty', () => {
    const diff = [
      '--- a/a.txt',
      '+++ b/a.txt',
      '@@ -1,4 +1,3 @@',
      ' keep',
      '-one',
      '-two',
      '+ONE',
      ' tail',
      '',
    ].join('\n');
    const [file] = buildSideBySide(diff);
    expect(file.hunks[0].rows).toEqual([
      {
        kind: 'context',
        old: { lineNumber: 1, text: 'keep', kind: 'context', noNewline: false },
        new: { lineNumber: 1, text: 'keep', kind: 'context', noNewline: false },
      },
      {
        kind: 'change',
        old: { lineNumber: 2, text: 'one', kind: 'remove', noNewline: false },
        new: { lineNumber: 2, text: 'ONE', kind: 'add', noNewline: false },
      },
      {
        kind: 'remove',
        old: { lineNumber: 3, text: 'two', kind: 'remove', noNewline: false },
        new: null,
      },
      {
        kind: 'context',
        old: { lineNumber: 4, text: 'tail', kind: 'context', noNewline: false },
        new: { lineNumber: 3, text: 'tail', kind: 'context', noNewline: false },
      },
    ]);
  });

  it('renders add-only and remove-only blocks with an empty opposite side', () => {
    const addOnly = ['--- a/a', '+++ b/a', '@@ -1,1 +1,3 @@', ' a', '+b', '+c', ''].join('\n');
    const [addFile] = buildSideBySide(addOnly);
    expect(addFile.hunks[0].rows.map((row) => row.kind)).toEqual(['context', 'add', 'add']);
    expect(addFile.hunks[0].rows[1]).toEqual({
      kind: 'add',
      old: null,
      new: { lineNumber: 2, text: 'b', kind: 'add', noNewline: false },
    });

    const removeOnly = ['--- a/a', '+++ b/a', '@@ -1,3 +1,1 @@', '-a', '-b', ' c', ''].join('\n');
    const [removeFile] = buildSideBySide(removeOnly);
    expect(removeFile.hunks[0].rows.map((row) => row.kind)).toEqual(['remove', 'remove', 'context']);
    expect(removeFile.hunks[0].rows[0]).toEqual({
      kind: 'remove',
      old: { lineNumber: 1, text: 'a', kind: 'remove', noNewline: false },
      new: null,
    });
    expect(removeFile.hunks[0].rows[2].new).toEqual({
      lineNumber: 1,
      text: 'c',
      kind: 'context',
      noNewline: false,
    });
  });

  it('carries no-newline markers to the correct side of an aligned row', () => {
    const diff = [
      '--- a/a.txt',
      '+++ b/a.txt',
      '@@ -1 +1 @@',
      '-old',
      '\\ No newline at end of file',
      '+new',
      '\\ No newline at end of file',
      '',
    ].join('\n');
    const [file] = buildSideBySide(diff);
    expect(file.hunks[0].rows).toHaveLength(1);
    expect(file.hunks[0].rows[0]).toEqual({
      kind: 'change',
      old: { lineNumber: 1, text: 'old', kind: 'remove', noNewline: true },
      new: { lineNumber: 1, text: 'new', kind: 'add', noNewline: true },
    });
  });

  it('aligns every hunk independently and keeps the hunk header', () => {
    const diff = [
      '--- a/a.rs',
      '+++ b/a.rs',
      '@@ -1,2 +1,2 @@ first',
      '-a',
      '+b',
      ' c',
      '@@ -20,2 +20,2 @@ second',
      ' x',
      '-y',
      '+z',
      '',
    ].join('\n');
    const [file] = buildSideBySide(diff);
    expect(file.hunks.map((hunk) => hunk.header)).toEqual([
      '@@ -1,2 +1,2 @@ first',
      '@@ -20,2 +20,2 @@ second',
    ]);
    expect(file.hunks[0].rows.map((row) => row.kind)).toEqual(['change', 'context']);
    expect(file.hunks[1].rows.map((row) => row.kind)).toEqual(['context', 'change']);
    expect(file.hunks[1].rows[1].old?.lineNumber).toBe(21);
    expect(file.hunks[1].rows[1].new?.lineNumber).toBe(21);
  });

  it('works directly on a parsed hunk', () => {
    const [file] = parseUnifiedDiff(MODIFY_DIFF);
    expect(alignHunk(file.hunks[0])).toHaveLength(3);
    expect(buildSideBySide('')).toEqual([]);
  });
});
