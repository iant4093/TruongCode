// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { DiffView } from '../components/DiffView';
import { ReviewDiff } from '../components/ReviewDiff';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root;
let node: HTMLDivElement;

beforeEach(() => {
  node = document.createElement('div');
  document.body.append(node);
  root = createRoot(node);
});

afterEach(() => {
  document.getSelection()?.removeAllRanges();
  act(() => root.unmount());
  node.remove();
});

const patch = [
  '--- a/data.abc', '+++ b/data.abc',
  '@@ -4,3 +7,4 @@ section',
  ' context π',
  '-<before />',
  '+new 🦋',
  '+',
  '  \t',
  '\\ No newline at end of file',
].join('\n');
const render = (diff: string, view: 'inspector' | 'review' | 'split' = 'inspector') =>
  act(() => root.render(view === 'inspector'
    ? createElement(DiffView, { diff })
    : createElement(ReviewDiff, {
      path: 'data.abc', diff, split: view === 'split', threads: [],
      showComments: false, onCommentClick: vi.fn(),
    })));
const labels = () => [...node.querySelectorAll('.diff-line[role="group"]')].map(row => row.getAttribute('aria-label'));

it('announces the file, hunk, change kind and shifted line numbers without duplicating code', () => {
  render(patch);
  const heading = node.querySelector('.diff-file-head[role="heading"]');
  expect(heading?.getAttribute('aria-level')).toBe('4');
  expect(heading?.getAttribute('aria-label')).toBe('data.abc, modified, 2 additions, 1 deletion');
  expect(node.querySelectorAll('.diff-file-head > [aria-hidden="true"]')).toHaveLength(2);
  const view = node.querySelector('.diff-view[role="group"]');
  expect(view?.getAttribute('aria-label')).toBe('Unified diff');
  expect(node.querySelector('.diff-lines[role="group"]')?.getAttribute('aria-label')).toBe('@@ -4,3 +7,4 @@ section');
  expect(node.querySelector('.diff-hunk-head [aria-hidden="true"]')?.textContent).toBe('@@ -4,3 +7,4 @@ section');
  expect(labels()).toEqual([
    'Context old line 4, new line 7', 'Removed old line 5', 'Added line 8',
    'Added line 9, blank', 'Context old line 6, new line 10, whitespace only',
  ]);
  expect(node.querySelectorAll('.diff-ln[aria-hidden="true"], .diff-sign[aria-hidden="true"]')).toHaveLength(15);
  expect(node.querySelectorAll('.diff-line [tabindex]')).toHaveLength(0);
  expect(node.querySelectorAll('.diff-nonl')).toHaveLength(1);
  const code = [...node.querySelectorAll('.diff-text')];
  expect(code.map(line => line.textContent)).toEqual(['context π', '<before />', 'new 🦋', ' ', ' \t']);
  for (const line of code) expect(line.closest('[aria-hidden="true"]')).toBeNull();
  const range = document.createRange();
  range.selectNodeContents(code[2]!);
  document.getSelection()!.addRange(range);
  expect(document.getSelection()!.toString()).toBe('new 🦋');
  expect([...node.querySelectorAll('[aria-label]')].every(el => !el.getAttribute('aria-label')!.includes('🦋'))).toBe(true);
});

it('keeps split duplicates out of the accessibility tree and preserves line comment anchors', () => {
  render(patch);
  const expected = labels();
  for (const view of ['review', 'split'] as const) {
    render(patch, view);
    expect(labels()).toEqual(expected);
    expect(node.querySelectorAll('.diff-line[aria-hidden="true"]')).toHaveLength(view === 'split' ? 2 : 0);
    expect([...node.querySelectorAll('[data-review-anchor]')].map(row => row.getAttribute('data-review-anchor')))
      .toEqual(['new:7', 'old:5', 'new:8', 'new:9', 'new:10']);
    expect(node.querySelectorAll('[data-review-comment-button]')).toHaveLength(5);
  }
});

it('withholds unverified positions, preserves change types and creates no truncated comment target', () => {
  for (const header of ['@@ -0 +0 @@', '@@ -4294967296 +8 @@', '@@ -9,2 +8,2 @@']) {
    for (const view of ['inspector', 'review'] as const) {
      render([header, '-old', '+new', ''].join('\n'), view);
      expect(labels()).toEqual(['Removed old line', 'Added line']);
      expect(node.querySelectorAll('[data-review-comment-button]')).toHaveLength(view === 'review' ? 2 : 0);
    }
  }
  render('@@ -1 +1 @@\n-ok\n+yes');
  expect(labels()).toEqual(['Removed old line 1', 'Added line 1']);
  expect(node.querySelector('.diff-file-head')?.getAttribute('aria-label')).toBe('File 1, 1 addition, 1 deletion');
});

it('distinguishes created and deleted files, and leaves raw output intact', () => {
  render('--- /dev/null\n+++ b/a\n@@ -0,0 +1 @@\n+\n--- a/b\n+++ /dev/null\n@@ -7 +0,0 @@\n-deleted');
  expect([...node.querySelectorAll('[role="heading"]')].map(row => row.getAttribute('aria-label')))
    .toEqual(['a, created, 1 addition, 0 deletions', 'b, deleted, 0 additions, 1 deletion']);
  expect(labels()).toEqual(['Added line 1, blank', 'Removed old line 7']);
  render('not a diff\n<untrusted>');
  expect(node.querySelector('.diff-raw')?.textContent).toBe('not a diff\n<untrusted>');
  expect(labels()).toEqual([]);
});
