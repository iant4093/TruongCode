// @vitest-environment jsdom
import { act, createElement, Fragment } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { QuoteSelectionPopover } from '../components/QuoteSelectionPopover';
import { ReviewDiff } from '../components/ReviewDiff';
import { parseUnifiedDiff } from '../lib/diff';
import { addMessageQuote, composePromptWithQuotes, normalizeQuotePassage } from '../lib/messageQuotes';
import { resolveReviewQuoteSelection, sameReviewSelection, splitReviewSelectionText } from '../lib/messageQuotesDom';
import { reviewQuotePaths } from '../lib/reviewQuoteRange';

const path = 'src/current.txt';
const oldPath = 'src/old.txt';
const patch = [
  '--- a/' + oldPath, '+++ b/' + path, '@@ -8,4 +10,5 @@ section',
  ' context start', '-old value', '-old end', '+new value', '+', '+new end', ' context end',
  '@@ -90 +98 @@', '-older', '+later', '',
].join('\n');
const onQuote = vi.fn();
let panel: HTMLElement;
let root: Root;
function mount(split = false, diff = patch) {
  act(() => root.render(createElement(Fragment, null,
    createElement('div', { 'data-review-diff': '', 'data-review-path': path },
      createElement(ReviewDiff, {
        split, diff, path, oldPath, threads: [], showComments: false, showWordDiff: false, onCommentClick: vi.fn(),
      })),
    createElement(QuoteSelectionPopover, { onQuote }),
  )));
}

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  onQuote.mockReset();
  panel = document.createElement('div');
  document.body.append(panel);
  root = createRoot(panel);
});
afterEach(() => {
  act(() => root.unmount());
  panel.remove();
  window.getSelection()?.removeAllRanges();
  vi.unstubAllGlobals();
});

function chunk(text: string, side?: string) {
  return [...panel.querySelectorAll<HTMLElement>('.diff-text')].find(
    (node) => node.textContent === text && (!side || node.dataset.reviewColumn === side),
  )!;
}

function select(a: HTMLElement, b = a, from = 0, to = b.textContent!.length) {
  const range = document.createRange();
  range.setStart(a.firstChild!, from);
  range.setEnd(b.firstChild!, to);
  range.getBoundingClientRect = () => new DOMRect(20, 50, 100, 12);
  const selection = window.getSelection()!;
  selection.removeAllRanges();
  selection.addRange(range);
  return resolveReviewQuoteSelection(selection);
}

it('quotes a renamed file with verified contiguous lines, partial endpoints and empty interior lines', () => {
  mount();
  const revised = select(chunk('new value'), chunk('new end'), 2, 5)!;
  expect(revised).toMatchObject({ text: 'w value\n\nnew e', detail: 'src/current.txt:11-13 (new)' });
  const original = select(chunk('context start'), chunk('old end'))!;
  expect(original).toMatchObject({ text: 'context start\nold value\nold end', detail: 'src/old.txt:8-10 (old)' });
  expect(select(chunk('context start'))?.detail).toBe('src/current.txt:10 (new)');
  expect(select(chunk('old value'), chunk('old end'), 0, 0)?.detail).toBe('src/old.txt:9 (old)');
  expect(select(chunk('old value'), chunk('old end'), 9)?.detail).toBe('src/old.txt:10 (old)');
  const added = addMessageQuote([], revised, { id: 'one' });
  const both = addMessageQuote(added.quotes, original, { id: 'two' });
  expect(composePromptWithQuotes('Explain', both.quotes)).toContain(
    '> [Review · src/current.txt:11-13 (new)] w value\n>\n> new e\n\n' +
    '> [Review · src/old.txt:8-10 (old)] context start\n> old value\n> old end',
  );
});

it('retains exact single-side text and rejects crossed split selections', () => {
  mount(true);
  for (const side of ['old', 'new']) {
    const quote = select(chunk('context start', side), chunk('context end', side))!;
    expect(quote.detail).toBe(side === 'old' ? 'src/old.txt:8-11 (old)' : 'src/current.txt:10-14 (new)');
    expect(quote.text).toBe(side === 'old' ? 'context start\nold value\nold end\ncontext end'
      : 'context start\nnew value\n\nnew end\ncontext end');
    expect(splitReviewSelectionText(window.getSelection()!.getRangeAt(0))).toBe(quote.text);
  }
  expect(select(chunk('old value'), chunk('new end'))).toBeNull();
});

it('keeps only the path for a mixed, multi-hunk, clipped or mismatched passage', () => {
  mount();
  expect(select(chunk('old end'), chunk('new value'))).toMatchObject({ detail: path, text: 'old end\nnew value' });
  expect(select(chunk('new end'), chunk('later'))?.detail).toBe(path);
  const pane = panel.querySelector<HTMLElement>('[data-review-diff]')!;
  pane.dataset.reviewTruncated = 'true';
  expect(select(chunk('old end'))?.detail).toBe(path);
  delete pane.dataset.reviewTruncated;
  chunk('new end').dataset.reviewNewLine = '17';
  expect(select(chunk('new value'), chunk('new end'))?.detail).toBe(path);
  const long = 'x'.repeat(1201);
  mount(false, patch.replace('new value', long));
  expect(select(chunk(long))?.detail).toBe(path);
  mount(false, patch.replace('a/' + oldPath, 'a/wrong-file.txt'));
  expect(select(chunk('old end'))?.detail).toBe(path);
});

it('refuses incomplete, overlapping, headerless and ambiguous patches while handling additions and deletions', () => {
  for (const diff of [
    patch.split(' context end')[0]!, patch.replace('-90 +98', '-10 +98'),
    patch.slice(patch.indexOf('@@')), patch + patch, patch.replace('-8,4', '-0,4'),
  ]) expect(reviewQuotePaths(diff, parseUnifiedDiff(diff), path, oldPath)).toBeNull();
  const created = '--- /dev/null\n+++ b/file.txt\n@@ -0,0 +1 @@\n+hello\n';
  const deleted = '--- a/file.txt\n+++ /dev/null\n@@ -1 +0,0 @@\n-hello\n';
  expect(reviewQuotePaths(created, parseUnifiedDiff(created), 'file.txt', null)).toEqual({ new: 'file.txt' });
  expect(reviewQuotePaths(deleted, parseUnifiedDiff(deleted), 'file.txt', null)).toEqual({ old: 'file.txt' });
});

it('checks the original nodes before the floating action accepts even an identical replacement', () => {
  mount();
  const original = chunk('old value');
  const captured = select(original)!;
  act(() => { document.dispatchEvent(new Event('selectionchange')); });
  const button = document.querySelector<HTMLButtonElement>('.quote-selection-button')!;
  expect(button).toBeTruthy();
  const replacement = original.cloneNode(true) as HTMLElement;
  original.replaceWith(replacement);
  const changed = select(replacement)!;
  expect(changed.detail).toBe(captured.detail);
  expect(sameReviewSelection(captured, changed)).toBe(false);
  act(() => button.click());
  expect(onQuote).not.toHaveBeenCalled();
  act(() => { document.dispatchEvent(new Event('selectionchange')); });
  act(() => document.querySelector<HTMLButtonElement>('.quote-selection-button')!.click());
  expect(onQuote).toHaveBeenCalledWith({
    role: 'review', text: 'old value', detail: 'src/old.txt:9 (old)', turnId: '', messageId: null,
  });
});

it('preserves layout during large whitespace selections without repeatedly shifting lines', () => {
  const input = ' \n'.repeat(32_000) + '\t   code \f\v\r\n\n\n\n  value\u00a0 \n';
  expect(normalizeQuotePassage(input)).toBe('\t   code\n\n  value');
});
