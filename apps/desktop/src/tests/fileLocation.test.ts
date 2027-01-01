import { describe, expect, it } from 'vitest';
import { filePoint } from '../lib/fileLocation';
import { fileQueryPosition, fileQueryTarget } from '../lib/files';
import { fileTargetLabel, replyTarget } from '../lib/fileNavigation';
import { previewDestination } from '../lib/filePreview';

const file = (name: string) => ({ path: 'src/' + name, name, dir: 'src' });
const point = { line: 12, column: 5 };
const target = { kind: 'file', path: 'src/name.ts', ...point };

describe('explicit source points', () => {
  it.each([':12:5', '#L12C5', ':0012:005'])('resolves %s before path decoding and never puts it in a host path', suffix => {
    for (const path of ['src/name.ts', './src/name.ts', '/repo/src/name.ts', 'file:///repo/src/name.ts']) {
      expect(replyTarget(path + suffix, '/repo')).toEqual(target);
    }
    expect(replyTarget('D:\\repo\\src\\name.ts' + suffix, 'd:/Repo')).toEqual(target);
    expect(replyTarget('file:///d:/Repo/src/name.ts' + suffix, 'D:\\repo')).toEqual(target);
    expect(fileQueryTarget('D:\\Repo\\src\\name.ts' + suffix)).toEqual({ query: 'D:\\Repo\\src\\name.ts', ...point });
    expect(replyTarget('src/a%23b.ts' + suffix, '/repo')).toEqual({ ...target, path: 'src/a#b.ts' });
  });

  it('describes the actual point and leaves ordinary lines, ranges and headings intact', () => {
    expect(fileTargetLabel({ kind: 'file', path: target.path, ...point })).toBe('Open src/name.ts at line 12, column 5');
    expect(replyTarget('src/a.ts:12-15', '/repo')).toMatchObject({ line: 12, endLine: 15 });
    // Replies reject ambiguous line-like headings. An ordinary heading
    // containing those same characters keeps its exact spelling.
    expect(replyTarget('docs/a.md#L12C5-section', '/repo')).toBeNull();
    expect(replyTarget('docs/a.md#section-L12C5', '/repo')).toMatchObject({ heading: 'section-L12C5' });
    expect(fileQueryTarget('src/a.ts:0')).toEqual({ query: 'src/a.ts', line: 1 });
    expect(fileQueryTarget('src/a.ts#L0')).toEqual({ query: 'src/a.ts', line: 1 });
    expect(filePoint('src/a.ts#L1-L3')).toBeUndefined();
    expect(filePoint('src/a.ts:4294967295:4294967295')).toEqual({ index: 8, line: 4294967295, column: 4294967295 });
  });

  it('never mistakes a bad line for a column or a bad column for a line', () => {
    for (const suffix of [':0:2', ':3:0', '#L1C0', '#L0C1', ':4294967296:2', ':2:4294967296',
      '#L2C4294967296', '#L4294967296C2', ':' + '9'.repeat(700) + ':1']) {
      const raw = 'src/file.ts' + suffix;
      expect(filePoint(raw)).toBeNull();
      expect(fileQueryTarget(raw)).toEqual({ query: raw });
      expect(replyTarget(raw, '/repo')).toBeNull();
    }
    for (const query of [':12:5', '#L12C5', 'src/a:1:2:3', 'D:12:5', 'src/a:-1:4', 'src/a::5', 'src/a:1:-2']) {
      expect(fileQueryTarget(query)).toEqual({ query });
      expect(replyTarget(query, '/repo')).toBeNull();
    }
  });

  it('keeps schemes, encodings, escape paths, ranges and fragments separate', () => {
    for (const href of ['javascript:12:5', 'data:12:5', 'shell:12:5', 'tauri:12:5', 'http:12:5',
      'file:12:5', 'src/a.ts%3A12%3A5', 'src%2fname.ts:12:5', '../a:12:5', '/repo2/a:12:5',
      'file:///D:/Repo/a:12:5', 'src/a:12:5#L1', 'src/a#L1:12:5', 'src/a#L1-L2:5', 'src/a:12:5-9']) {
      expect(replyTarget(href, '/repo'), href).toBeNull();
    }
    const url = 'https://example.org/src/a.ts:12:5#L12C5';
    expect(replyTarget(url, '/repo')).toEqual({ kind: 'external', url });
  });

  it('treats only explicit line fragments as points in a Markdown preview', () => {
    const page = 'docs/guide.md';
    expect(previewDestination('#L12C5', page)).toEqual({ kind: 'line', path: page, ...point });
    expect(previewDestination('../src/a.ts#L12C5', page)).toEqual({ kind: 'line', path: 'src/a.ts', ...point });
    expect(previewDestination('../src/a.ts:12:5', page)).toEqual({ kind: 'file', path: 'src/a.ts:12:5' });
    expect(previewDestination('../src/a%23L12C5', page)).toEqual({ kind: 'file', path: 'src/a#L12C5' });
    expect(previewDestination('#L12C5-heading', page)).toEqual({ kind: 'heading', path: page, heading: 'L12C5-heading' });
    expect(previewDestination('#section:12:5', page)).toEqual({ kind: 'heading', path: page, heading: 'section:12:5' });
    for (const href of ['#L1C0', '#L0C2', '#L1C4294967296', 'javascript:12:5', '../../bad#L12C5']) {
      expect(previewDestination(href, page)).toEqual({ kind: 'blocked' });
    }
  });

  it('resolves against each literal filename without deriving new paths', () => {
    for (const raw of ['notes:12:5', 'src/notes:12:5', '.\\src\\notes:12:5']) {
      const query = fileQueryTarget(raw);
      expect(fileQueryPosition(raw, query, file('notes:12:5'))).toBeUndefined();
      expect(fileQueryPosition(raw, query, file('notes:12'))).toMatchObject({ line: 5, column: undefined });
      expect(fileQueryPosition(raw, query, file('notes'))).toMatchObject(point);
    }
    expect(fileQueryPosition('notes#L12C5', fileQueryTarget('notes#L12C5'), file('notes#L12C5'))).toBeUndefined();
  });
});

it('resolves ordered source ranges without converting an invalid end into a start or a column', () => {
  const raw = 'docs/guide.md#L3-L9';
  const result = fileQueryTarget(raw);
  expect(result).toEqual({ query: 'docs/guide.md', line: 3, endLine: 9 });
  expect(fileQueryPosition(raw, result, { path: 'docs/guide.md', name: 'guide.md', dir: 'docs' }))
    .toEqual({ line: 3, endLine: 9, label: 'Lines 3–9' });
  expect(fileQueryPosition(raw, result, { path: raw, name: 'guide.md#L3-L9', dir: 'docs' })).toBeUndefined();
  expect(fileQueryTarget('a#L4-L4')).toEqual({ query: 'a', line: 4 });
  for (const query of ['#L4-L6', 'a#L0-L2', 'a#L8-L7', 'a#L2-L0', 'a#L2-L4294967296',
    'a#L2-L' + '9'.repeat(700), 'a#L3-L', 'a#L5C3-L7', 'a#L3-8']) {
    expect(fileQueryTarget(query)).toEqual({ query });
  }
});
