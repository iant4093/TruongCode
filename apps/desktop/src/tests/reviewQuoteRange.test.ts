// @vitest-environment jsdom
import { act, createElement, Fragment } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { QuoteSelectionPopover } from '../components/QuoteSelectionPopover';
import { ReviewDiff } from '../components/ReviewDiff';
import { parseUnifiedDiff } from '../lib/diff';
import { addMessageQuote, composePromptWithQuotes, normalizeQuotePassage } from '../lib/messageQuotes';
import {
  canCommentOnSelection, commentOnSelection, resolveReviewQuoteSelection, sameReviewActions,
  sameReviewSelection, splitReviewSelectionText,
} from '../lib/messageQuotesDom';
import { reviewQuotePaths } from '../lib/reviewQuoteRange';
import { buildReviewAnchors } from '../lib/reviewComments';
import { indexReviewRanges } from '../lib/reviewRanges';
import { registerCommentPane } from '../lib/reviewSelectionComment';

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

it('keeps both verified names and ranges when only filename spaces changed', () => {
  const prior = 'src/route  2.txt';
  const current = 'src/route\u00a02.txt';
  const diff = patch.replace(oldPath, prior).replace(path, current);
  act(() => root.render(createElement('div', { 'data-review-diff': '', 'data-review-path': current },
    createElement(ReviewDiff, {
      diff, path: current, oldPath: prior, split: true, threads: [], showComments: false,
      showWordDiff: false, onCommentClick: vi.fn(),
    }))));
  expect(select(chunk('old value'), chunk('old end'))?.detail).toBe(prior + ':9-10 (old)');
  expect(select(chunk('new value'), chunk('new end'))?.detail).toBe(current + ':11-13 (new)');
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

function offer(diff = patch) {
  const open = vi.fn(() => true);
  const pane = panel.querySelector('[data-review-diff]')!;
  const select = indexReviewRanges(buildReviewAnchors(path, oldPath, diff));
  const cleanup = registerCommentPane(pane, { owner: {}, select, open });
  return { pane, cleanup, open };
}

it.each([false, true])('comments on the selected full rows with empty interior lines and partial tokens (split %s)', split => {
  mount(split);
  const { open, cleanup } = offer();
  const before = select(chunk('new value'), chunk('new end'), 2, 3)!;
  expect(canCommentOnSelection(before)).toBe(true);
  expect(commentOnSelection(before)).toBe(true);
  expect(open).toHaveBeenCalledWith(expect.objectContaining({
    key: 'new:11', path, oldPath, side: 'new', line: 11, endLine: 13, text: 'new value\n\nnew end',
  }));
  expect(window.getSelection()!.rangeCount).toBe(0);
  expect(commentOnSelection(before)).toBe(false);
  const previous = select(chunk('old value'), chunk('old end'), 1, 5)!;
  expect(commentOnSelection(previous)).toBe(true);
  expect(open).toHaveBeenLastCalledWith(expect.objectContaining({
    key: 'old:9', path, oldPath, side: 'old', line: 9, endLine: 10, text: 'old value\nold end',
  }));
  expect(open).toHaveBeenCalledTimes(2);
  expect(onQuote).not.toHaveBeenCalled();
  cleanup();
});

it('trims column-zero boundaries, rejects unsupported spans, and leaves unrelated quotes intact', () => {
  mount();
  const { open, cleanup } = offer();
  expect(commentOnSelection(select(chunk('old value'), chunk('old end'), 0, 0))).toBe(true);
  expect(open).toHaveBeenLastCalledWith(expect.objectContaining({ key: 'old:9', text: 'old value' }));
  expect(open.mock.calls[0]).not.toContainEqual(expect.objectContaining({ endLine: expect.anything() }));
  expect(commentOnSelection(select(chunk('old value'), chunk('old end'), 9, 4))).toBe(true);
  expect(open).toHaveBeenLastCalledWith(expect.objectContaining({ key: 'old:10', text: 'old end' }));
  for (const [a, b] of [
    ['old value', 'new end'], ['context start', 'old end'], ['new end', 'later'], ['context start', 'new value'],
  ]) {
    const quote = select(chunk(a), chunk(b));
    expect(quote).toBeTruthy();
    expect(canCommentOnSelection(quote)).toBe(false);
    expect(commentOnSelection(quote)).toBe(false);
  }
  expect(open).toHaveBeenCalledTimes(2);
  cleanup();
});

it('keeps a split old context copy quote-only and never infers anchors across columns', () => {
  mount(true);
  const { open, cleanup } = offer();
  const old = select(chunk('context start', 'old'));
  expect(old?.detail).toBe(oldPath + ':8 (old)');
  expect(canCommentOnSelection(old)).toBe(false);
  expect(canCommentOnSelection(select(chunk('context start', 'new')))).toBe(true);
  expect(canCommentOnSelection(select(chunk('context start', 'old'), chunk('old end')))).toBe(false);
  expect(commentOnSelection(select(chunk('old value'), chunk('new value')))).toBe(false);
  expect(open).not.toHaveBeenCalled();
  cleanup();
});

it('offers comments only for an active mounted pane and invalidates replaced or stale selections', () => {
  mount();
  const old = chunk('old value');
  expect(canCommentOnSelection(select(old))).toBe(false);
  const first = offer();
  const before = select(old)!;
  expect(canCommentOnSelection(before)).toBe(true);
  const second = offer();
  first.cleanup();
  const after = resolveReviewQuoteSelection()!;
  expect(sameReviewSelection(before, after)).toBe(true);
  expect(sameReviewActions(before, after)).toBe(false);
  expect(canCommentOnSelection(before)).toBe(false);
  expect(commentOnSelection(before)).toBe(false);
  expect(canCommentOnSelection(after)).toBe(true);
  second.pane.setAttribute('aria-hidden', 'true');
  expect(canCommentOnSelection(after)).toBe(false);
  expect(commentOnSelection(after)).toBe(false);
  second.pane.removeAttribute('aria-hidden');
  const replacement = old.cloneNode(true) as HTMLElement;
  old.replaceWith(replacement);
  expect(select(replacement)?.text).toEqual(before.text);
  expect(commentOnSelection(after)).toBe(false);
  expect(first.open).not.toHaveBeenCalled();
  expect(second.open).not.toHaveBeenCalled();
  second.cleanup();
});

it('rechecks source text outside partial endpoints, line identity and hunk ownership', () => {
  mount();
  const { open, pane, cleanup } = offer();
  const target = chunk('old value');
  const before = select(target, target, 1, 3)!;
  target.firstChild!.textContent = 'old altered';
  const relabeled = select(target, target, 1, 3)!;
  expect(before.text).toBe(relabeled.text);
  expect(canCommentOnSelection(relabeled)).toBe(false);
  expect(commentOnSelection(before)).toBe(false);
  target.firstChild!.textContent = 'old value';
  target.dataset.reviewOldLine = '10';
  expect(canCommentOnSelection(select(target))).toBe(false);
  target.dataset.reviewOldLine = '9';
  pane.setAttribute('data-review-truncated', '');
  expect(canCommentOnSelection(select(target))).toBe(false);
  pane.removeAttribute('data-review-truncated');
  pane.setAttribute('data-review-path', oldPath);
  expect(canCommentOnSelection(select(target))).toBe(false);
  expect(open).not.toHaveBeenCalled();
  cleanup();
});

it('offers the floating Comment action without changing existing Quote behavior', () => {
  mount();
  const { cleanup, open } = offer();
  const pick = () => {
    select(chunk('old value'), chunk('old end'));
    act(() => { document.dispatchEvent(new Event('selectionchange')); });
  };
  pick();
  const pop = () => document.querySelector<HTMLElement>('.quote-selection-popover')!;
  expect(pop().getAttribute('aria-label')).toBe('Selected diff text');
  expect(Array.from(pop().querySelectorAll('button')).map(button => button.getAttribute('aria-label')))
    .toEqual(['Quote selection', 'Comment on selected lines']);
  act(() => pop().querySelector<HTMLButtonElement>('[data-testid="quote-selection-button"]')!.click());
  expect(onQuote).toHaveBeenCalledWith({
    role: 'review', text: 'old value\nold end', turnId: '', messageId: null, detail: oldPath + ':9-10 (old)',
  });
  expect(open).not.toHaveBeenCalled();
  pick();
  act(() => pop().querySelector<HTMLButtonElement>('[aria-label="Comment on selected lines"]')!.click());
  expect(onQuote).toHaveBeenCalledTimes(1);
  expect(open).toHaveBeenCalledTimes(1);
  cleanup();
});
