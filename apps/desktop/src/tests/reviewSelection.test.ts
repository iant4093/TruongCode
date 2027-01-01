// @vitest-environment jsdom
import { createElement, act, useRef } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, expect, it, vi } from 'vitest';
import { ReviewDiff } from '../components/ReviewDiff';
import { getContextMenuRequest } from '../components/ContextMenu';
import { captureReviewPaletteSelection, copyReviewPassage, resolveReviewQuoteSelection } from '../lib/messageQuotesDom';
import { reviewTextSelection } from '../lib/reviewKeys';
import { selectReviewText, useReviewSelection } from '../lib/reviewSelection';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const patch = [
  '--- a/one.txt', '+++ b/one.txt', '@@ -1,4 +1,4 @@',
  ' \tstart ', '-  before', '+  after', ' ', ' end 🦊  ', '',
].join('\n');

function Viewer({ diff, split }: { diff: string; split: boolean }) {
  const ref = useRef<HTMLDivElement>(null);
  useReviewSelection(ref, Symbol(), true, split);
  return createElement('div', { ref, tabIndex: 0, 'data-review-diff': '', 'data-review-path': 'one.txt' },
    createElement('button', null, 'Header control'),
    createElement('div', { className: 'review-diff' },
      createElement(ReviewDiff, {
        path: 'one.txt', diff, split, showComments: true, threads: [], activeAnchorKey: 'new:2',
        onCommentClick: vi.fn(),
        renderCommentSlot: () => createElement('div', { 'data-review-comment-ui': '' },
          createElement('span', null, 'Note must remain private'), createElement('textarea')),
      })));
}

const roots: Root[] = [];
function render(split = false, diff = patch) {
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  roots.push(root);
  act(() => root.render(createElement(Viewer, { diff, split })));
  return host.querySelector<HTMLElement>('[data-review-diff]')!;
}

const copied = () => copyReviewPassage(document.getSelection()!.getRangeAt(0));

afterEach(() => {
  for (const root of roots.splice(0)) act(() => root.unmount());
  document.getSelection()?.removeAllRanges();
  document.body.replaceChildren();
});

it('copies the displayed unified rows exactly, excluding transcript, line controls and embedded notes', () => {
  document.body.append('Earlier chat');
  const pane = render();
  document.body.append('Later chat');
  expect(selectReviewText(pane)).toBe(true);
  expect(copied()).toBe('@@ -1,4 +1,4 @@\n\tstart \n  before\n  after\n\nend 🦊  ');
  expect(resolveReviewQuoteSelection()?.role).toBe('review');
  expect(pane.querySelector('[data-review-comment-ui]')?.textContent).toContain('Note must remain private');
  const first = pane.querySelector('[data-review-anchor="new:2"] .diff-text')!;
  const end = pane.querySelector('[data-review-anchor="new:4"] .diff-text')!;
  const selection = document.getSelection()!;
  selection.setBaseAndExtent(end, end.childNodes.length, first, 0);
  expect(copied()).toBe('  after\n\nend 🦊  ');
  expect(selection.anchorNode).toBe(end);
});

it.each([false, true])('distinguishes a blank spacer from a line containing one space, split=%s', split => {
  const pane = render(split, '--- /dev/null\n+++ b/one.txt\n@@ -0,0 +1,4 @@\n+start\n+\n+ \n+end\n');
  expect(selectReviewText(pane)).toBe(true);
  expect(copied()).toBe((split ? '' : '@@ -0,0 +1,4 @@\n') + 'start\n\n \nend');
});

it('keeps each side exact across duplicate context rows, whitespace and notes', () => {
  const pane = render(true);
  expect(selectReviewText(pane)).toBe(true);
  expect(copied()).toBe('\tstart \n  after\n\nend 🦊  ');
  for (const side of ['old', 'new'] as const) {
    expect(selectReviewText(pane, side)).toBe(true);
    expect(copied()).toBe('\tstart \n  ' + (side === 'old' ? 'before' : 'after') + '\n\nend 🦊  ');
    expect(resolveReviewQuoteSelection()?.detail).toBe('one.txt:1-4 (' + side + ')');
    expect(pane.querySelector<HTMLElement>('.diff-view')?.dataset.selecting).toBe(side);
  }
});

it('handles deletion-only and raw previews without reconstructing any missing text', () => {
  const removed = render(true, '--- a/one.txt\n+++ /dev/null\n@@ -1 +0,0 @@\n-removed\n');
  expect(selectReviewText(removed)).toBe(true);
  expect(copied()).toBe('removed');
  expect(selectReviewText(removed, 'new')).toBe(false);
  const raw = render(false, 'unparsed\ttext\n');
  expect(selectReviewText(raw)).toBe(true);
  expect(copied()).toBe('unparsed\ttext\n');
  expect(reviewTextSelection(removed)).toBeNull();
});

it('keeps untrusted gestures and hidden views from replacing a selection in an identical sibling', () => {
  const first = render();
  const second = render();
  second.focus();
  expect(selectReviewText(first)).toBe(true);
  const key = (target: HTMLElement, init: KeyboardEventInit) => {
    const event = new KeyboardEvent('keydown', { bubbles: true, cancelable: true, ...init });
    target.dispatchEvent(event);
    return event.defaultPrevented;
  };
  expect(key(second, { key: 'a', ctrlKey: true })).toBe(true);
  expect(key(second, { key: 'a', metaKey: true })).toBe(true);
  expect(key(second, { key: 'a', ctrlKey: true, altKey: true })).toBe(false);
  expect(key(second, { key: 'a', ctrlKey: true, isComposing: true })).toBe(false);
  expect(key(second, { key: 'F10', shiftKey: true })).toBe(true);
  expect(getContextMenuRequest()).toBeNull();
  for (const attr of ['inert', 'hidden', 'aria-hidden']) {
    second.setAttribute(attr, 'true');
    expect(selectReviewText(second)).toBe(false);
    expect(reviewTextSelection(second)).toBeNull();
    expect(reviewTextSelection(first)).not.toBeNull();
    second.removeAttribute(attr);
  }
  const field = second.querySelector('textarea')!;
  field.focus();
  expect(key(field, { key: 'a', ctrlKey: true })).toBe(false);
  expect(key(field, { key: 'F10', shiftKey: true })).toBe(false);
  expect(document.activeElement).toBe(field);
});

function reader(split = false) {
  const pane = render(split);
  const body = pane.querySelector<HTMLElement>('.diff-view')!;
  vi.spyOn(body, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 0, 600, 400));
  pane.focus();
  return { pane, body, selection: document.getSelection()! };
}

it.each([false, true])('resumes a backwards range in the same mounted diff once, split=%s', split => {
  const { pane, selection } = reader(split);
  expect(selectReviewText(pane, 'old')).toBe(true);
  const { anchorNode, anchorOffset, focusNode, focusOffset } = selection;
  selection.setBaseAndExtent(focusNode!, focusOffset, anchorNode!, anchorOffset);
  const text = copied();
  const resume = captureReviewPaletteSelection(pane);
  expect(resume).toBeDefined();
  const input = document.body.appendChild(document.createElement('input'));
  input.focus();
  selection.removeAllRanges();
  input.value = 'filter';
  pane.focus();
  resume!();
  expect(selection.anchorNode).toBe(focusNode);
  expect(selection.anchorOffset).toBe(focusOffset);
  expect(selection.focusNode).toBe(anchorNode);
  expect(selection.focusOffset).toBe(anchorOffset);
  expect(copied()).toBe(text);
  expect(text).not.toContain('Note must remain private');
  selection.removeAllRanges();
  resume!();
  expect(selection.isCollapsed).toBe(true);
});

it.each(['owner', 'target', 'path', 'renamed', 'source', 'side', 'line', 'node', 'blur', 'hide', 'hidden', 'row', 'range', 'newer'])(
  'discards the diff bookmark after a change to %s and never moves focus', change => {
    const { pane, body, selection } = reader(true);
    expect(selectReviewText(pane, 'new')).toBe(true);
    const start = selection.anchorNode as HTMLElement;
    const resume = captureReviewPaletteSelection(pane);
    expect(resume).toBeDefined();
    if (change === 'newer') expect(captureReviewPaletteSelection(pane)).toBeDefined();
    selection.removeAllRanges();
    if (change === 'owner') {
      act(() => roots[0]!.render(createElement(Viewer, { diff: patch, split: true })));
      expect(body).toBe(pane.querySelector('.diff-view'));
    }
    if (change === 'target') pane.querySelector('textarea')!.focus();
    if (change === 'path') pane.dataset.reviewPath = 'other.txt';
    if (change === 'renamed') body.dataset.reviewNewPath = 'renamed.txt';
    if (change === 'source') start.textContent = '  changed  ';
    if (change === 'side') start.dataset.reviewColumn = 'old';
    if (change === 'line') start.dataset.reviewNewLine = '101';
    if (change === 'row') start.hidden = true;
    if (change === 'node') start.replaceWith(start.cloneNode(true));
    if (change === 'blur') window.dispatchEvent(new Event('blur'));
    if (change === 'hide') window.dispatchEvent(new Event('truongcode-tray-visibility'));
    if (change === 'hidden') body.hidden = true;
    if (change === 'range') expect(selectReviewText(pane, 'old')).toBe(true);
    const focus = document.activeElement;
    const text = selection.toString();
    resume!();
    expect(document.activeElement).toBe(focus);
    expect(selection.toString()).toBe(text);
    expect(selection.isCollapsed).toBe(change !== 'range');
  });

it('releases a detached reader even if the original DOM is later reattached', () => {
  const { pane, selection } = reader();
  expect(selectReviewText(pane)).toBe(true);
  const resume = captureReviewPaletteSelection(pane);
  expect(resume).toBeDefined();
  selection.removeAllRanges();
  act(() => roots.pop()!.unmount());
  document.body.append(pane);
  pane.focus();
  expect(selectReviewText(pane)).toBe(true);
  expect(captureReviewPaletteSelection(pane)).toBeUndefined();
  selection.removeAllRanges();
  resume!();
  expect(selection.isCollapsed).toBe(true);
});
