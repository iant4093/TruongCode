// @vitest-environment jsdom
import { act, createElement, StrictMode } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { ReviewDiff } from '../components/ReviewDiff';
import { resolveReviewQuoteSelection } from '../lib/messageQuotesDom';
import { APPEARANCE_CHANGE_EVENT } from '../lib/preferences';
import { reviewHighlightKey } from '../lib/reviewHighlight';

const syntax = vi.hoisted(() => ({
  ready: false,
  color: 'red',
  pending: Promise.resolve(true),
  finish: () => {},
}));
vi.mock('../lib/highlight', async (original) => ({
  ...await original<typeof import('../lib/highlight')>(),
  isHighlighterReady: () => syntax.ready,
  ensureHighlighter: () => syntax.pending,
  highlightTokens: (text: string) => text.split('\n').map(content => [{ content, color: syntax.color }]),
}));

const host = document.createElement('div');
const source = 'const review = (items: string[]) => items.join(", ");';
const comment = vi.fn();
let root: Root;

function render({ split = false, path = 'src/sample.ts', owner = 'first', line = source, find = false } = {}) {
  const diff = [
    '--- a/' + path, '+++ b/' + path, '@@ -8 +10 @@', '-' + line.replace(', ', '.'), '+' + line, '',
  ].join('\n');
  const findMarks = find ? new Map([[reviewHighlightKey(0, 0, 1), [{ start: 6, end: 12, current: true }]]]) : undefined;
  return act(async () => {
    root.render(createElement(StrictMode, {}, createElement('div',
      { key: owner, tabIndex: 0, 'data-review-diff': '', 'data-review-path': path },
      createElement(ReviewDiff, { path, split, diff, findMarks, threads: [], showComments: false, onCommentClick: comment }),
    )));
  });
}

const pane = () => host.querySelector<HTMLElement>('[data-review-diff]')!;
const state = () => host.querySelector<HTMLElement>('[data-review-highlight]')!.dataset.reviewHighlight;
const added = () => host.querySelector<HTMLElement>('.diff-line-add .diff-text')!;
const load = () => act(async () => { syntax.finish(); await syntax.pending; });
const release = () => act(async () => {
  document.getSelection()!.removeAllRanges();
  document.dispatchEvent(new Event('selectionchange'));
});
const select = (reverse = false) => {
  const walker = document.createTreeWalker(added(), NodeFilter.SHOW_TEXT);
  for (let node = walker.nextNode(); node; node = walker.nextNode()) {
    const index = node.textContent!.indexOf('review');
    if (index < 0) continue;
    document.getSelection()!.setBaseAndExtent(node, reverse ? index + 6 : index, node, reverse ? index : index + 6);
    return node;
  }
  throw new Error('Expected review identifier');
};

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  document.body.append(host);
  root = createRoot(host);
  syntax.ready = false;
  syntax.color = 'red';
  syntax.pending = new Promise(resolve => {
    syntax.finish = () => { syntax.ready = true; resolve(true); };
  });
  comment.mockClear();
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  document.getSelection()!.removeAllRanges();
  vi.unstubAllGlobals();
});

it.each([[false, false], [false, true], [true, false], [true, true]])(
  'preserves live copy and quote until release (split %s, reverse %s)', async (split, reverse) => {
    await render({ split });
    pane().focus();
    const selected = select(reverse);
    const anchor = document.getSelection()!.anchorOffset;
    const quote = resolveReviewQuoteSelection();
    expect(quote).toMatchObject({ text: 'review', detail: 'src/sample.ts:10 (new)' });
    const word = added().querySelector('[data-review-word-change]');
    expect(word).not.toBeNull();
    await load();
    await render({ split });
    expect(document.activeElement).toBe(pane());
    expect(document.getSelection()!.anchorNode).toBe(selected);
    expect(document.getSelection()!.anchorOffset).toBe(anchor);
    expect(document.getSelection()!.toString()).toBe('review');
    expect(added().querySelector('[data-review-word-change]')).toBe(word);
    expect(state()).toBe('loading');
    const clipboard = vi.fn();
    const event = new Event('copy', { bubbles: true, cancelable: true });
    Object.defineProperty(event, 'clipboardData', { value: { setData: clipboard } });
    pane().dispatchEvent(event);
    expect(event.defaultPrevented).toBe(split);
    if (split) expect(clipboard).toHaveBeenCalledExactlyOnceWith('text/plain', 'review');
    expect(resolveReviewQuoteSelection()).toMatchObject({ text: quote!.text, detail: quote!.detail });
    await release();
    expect(state()).toBe('shiki');
    expect(added().textContent).toBe(source);
    expect(added().querySelector('.diff-token.diff-word-add')?.textContent).toBe(word!.textContent);
    expect(document.activeElement).toBe(pane());
    expect(comment).not.toHaveBeenCalled();
  },
);

function pointer(type: string, id: number) {
  const event = new MouseEvent(type, { bubbles: true, button: 0 });
  Object.defineProperties(event, { pointerId: { value: id }, isPrimary: { value: true } });
  act(() => { added().dispatchEvent(event); });
}

it.each(['pointercancel', 'blur'])('releases an aborted gesture after %s with the focused button intact', async type => {
  await render();
  const commentButton = host.querySelector<HTMLButtonElement>('.diff-line-add button')!;
  commentButton.focus();
  pointer('pointerdown', 4);
  await load();
  expect(state()).toBe('loading');
  if (type === 'blur') act(() => { window.dispatchEvent(new Event('blur')); });
  else pointer(type, 4);
  expect(state()).toBe('shiki');
  expect(document.activeElement).toBe(commentButton);
  expect(comment).not.toHaveBeenCalled();
});

it('does not remove the pointer anchor between pressing and starting a backwards drag', async () => {
  await render();
  const original = added().firstChild!;
  pointer('pointerdown', 1);
  await load();
  pointer('pointerup', 2);
  expect(added().firstChild).toBe(original);
  const selected = select(true);
  pointer('pointerup', 1);
  expect(document.getSelection()!.focusNode).toBe(selected);
  expect(state()).toBe('loading');
  await release();
  expect(state()).toBe('shiki');
});

it('does not resume a new review from a prior owner’s pointer release', async () => {
  await render();
  const old = added();
  pointer('pointerdown', 1);
  await load();
  expect(state()).toBe('loading');
  await render({ owner: 'next' });
  expect(old.isConnected).toBe(false);
  expect(state()).toBe('shiki');
  pointer('pointerdown', 2);
  syntax.color = 'blue';
  await act(async () => { window.dispatchEvent(new Event(APPEARANCE_CHANGE_EVENT)); });
  pointer('pointerup', 1);
  expect(added().querySelector<HTMLElement>('.diff-token')?.style.color).toBe('red');
  pointer('pointerup', 2);
  expect(added().querySelector<HTMLElement>('.diff-token')?.style.color).toBe('blue');
  expect(resolveReviewQuoteSelection()).toBeNull();
  expect(comment).not.toHaveBeenCalled();
});

it('coalesces theme changes and keeps a selected Find mark until release', async () => {
  await load();
  await render({ find: true });
  const token = added().querySelector<HTMLElement>('.diff-token')!;
  expect(token.style.color).toBe('red');
  const selected = select();
  for (const color of ['green', 'blue']) {
    syntax.color = color;
    await act(async () => { window.dispatchEvent(new Event(APPEARANCE_CHANGE_EVENT)); });
    expect(document.getSelection()!.focusNode).toBe(selected);
    expect(token.style.color).toBe('red');
  }
  await release();
  expect(added().querySelector<HTMLElement>('.diff-token')?.style.color).toBe('blue');
  expect(added().closest('[data-review-hit]')?.getAttribute('data-review-hit')).toBe('current');
});

it('drops the wait on changed source and never transfers a saved selection to a new owner', async () => {
  await render();
  const first = select();
  await load();
  expect(state()).toBe('loading');
  await render({ line: source.replace('review', 'revised') });
  expect(first.isConnected).toBe(false);
  expect(added().textContent).toContain('revised');
  expect(state()).toBe('shiki');
  await render();
  const second = select();
  syntax.color = 'blue';
  await act(async () => { window.dispatchEvent(new Event(APPEARANCE_CHANGE_EVENT)); });
  await render({ owner: 'next' });
  expect(second.isConnected).toBe(false);
  expect(resolveReviewQuoteSelection()).toBeNull();
  expect(added().querySelector<HTMLElement>('.diff-token')?.style.color).toBe('blue');
  await release();
  expect(added().textContent).toBe(source);
});
