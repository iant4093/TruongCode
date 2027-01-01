// @vitest-environment jsdom
import { afterEach, expect, it, vi } from 'vitest';
import { findSelection } from '../lib/findSelection';

const atPoint = Object.getOwnPropertyDescriptor(document, 'elementsFromPoint');
const clientRects = Object.getOwnPropertyDescriptor(Range.prototype, 'getClientRects');

afterEach(() => {
  document.getSelection()!.removeAllRanges();
  document.body.replaceChildren();
  if (clientRects) Object.defineProperty(Range.prototype, 'getClientRects', clientRects);
  else Reflect.deleteProperty(Range.prototype, 'getClientRects');
  if (atPoint) Object.defineProperty(document, 'elementsFromPoint', atPoint);
  else Reflect.deleteProperty(document, 'elementsFromPoint');
});

function fixture(parts = ['first ', '👩🏾‍', '💻', ' last']) {
  const pane = document.body.appendChild(document.createElement('div'));
  pane.tabIndex = 0;
  pane.innerHTML = '<div class="transcript-content"><div class="turns"><article class="turn" data-turn-id="row">' +
    '<div class="turn-response"><div class="turn-feed" data-quote-role="assistant" data-quote-message-id="reply">' +
    '<div class="md-body" data-find-message-id="reply"><pre><code></code></pre></div></div></div>' +
    '</article></div></div><div data-find-overlay aria-hidden="true"></div>';
  const body = pane.querySelector<HTMLElement>('.md-body')!;
  const code = body.querySelector('code')!;
  const overlay = pane.querySelector<HTMLElement>('[data-find-overlay]')!;
  const boxes = [new DOMRect(18, 24, 30, 15), new DOMRect(18, 44, 15, 15)];
  const marks = boxes.map(box => {
    const mark = overlay.appendChild(document.createElement('span'));
    mark.dataset.findMatch = '2';
    mark.dataset.findCurrent = 'true';
    mark.className = 'find-match is-current';
    mark.getBoundingClientRect = () => box;
    return mark;
  });
  const text = parts.map(part => code.appendChild(document.createElement('span')).appendChild(document.createTextNode(part)));
  pane.getBoundingClientRect = () => new DOMRect(8, 16, 190, 110);
  code.parentElement!.getBoundingClientRect = pane.getBoundingClientRect;
  const top = vi.fn((): Element[] => [code, body]);
  Object.defineProperty(document, 'elementsFromPoint', { configurable: true, value: top });
  Object.defineProperty(Range.prototype, 'getClientRects', { configurable: true, value: () => boxes });
  const match = (first = 1, from = 0, last = 2, to = text[last].length) =>
    findSelection(pane, { node: text[first], offset: from }, { node: text[last], offset: to }, 2);
  return { pane, body, code, overlay, boxes, marks, text, top, match };
}

it('selects only the exact original grapheme after the overlay retires', () => {
  const { pane, text, match, overlay } = fixture();
  expect(match(1, 1)).toBeUndefined();
  expect(match(2)).toBeUndefined();
  expect(match(1, 0, 1)).toBeUndefined();
  const hit = match()!;
  expect(hit).toMatchObject({ turnId: 'row', prompt: false, id: 'reply' });
  expect(hit.painted()).toBe(true);
  hit.select(() => true);
  expect(document.getSelection()!.isCollapsed).toBe(true);
  overlay.remove();
  expect(hit.painted()).toBe(false);
  hit.select(() => true);
  expect(document.activeElement).toBe(pane);
  expect(document.getSelection()!.anchorNode).toBe(text[1]);
  expect(document.getSelection()!.focusNode).toBe(text[2]);
  expect(document.getSelection()!.toString()).toBe('👩🏾‍💻');
});

it('checks combining marks, caps and every selected node including the middle of an inline phrase', () => {
  const { match, text } = fixture(['A ', 'e', '\u0301', ' phrase', 'x'.repeat(1201)]);
  expect(match(1, 0, 1)).toBeUndefined();
  expect(match(2)).toBeUndefined();
  expect(match(1, 0, 3)).toBeDefined();
  expect(match(4, 0, 4)).toBeUndefined();
  text[2].parentElement!.hidden = true;
  expect(match(1, 0, 3)).toBeUndefined();
});

it('requires complete painted rectangles within chat and code bounds', () => {
  const { pane, code, boxes, top, marks, match } = fixture();
  const result = match()!;
  top.mockReturnValue([document.body]);
  expect(result.painted()).toBe(false);
  top.mockReturnValue([code]);
  code.parentElement!.getBoundingClientRect = () => new DOMRect(8, 16, 190, 40);
  expect(result.painted()).toBe(false);
  code.parentElement!.getBoundingClientRect = pane.getBoundingClientRect;
  boxes[1].x = 4;
  expect(result.painted()).toBe(false);
  boxes[1].x = 18;
  expect(result.painted()).toBe(true);
  const header = document.createElement('div');
  header.className = 'find-bar';
  header.getBoundingClientRect = () => new DOMRect(4, 16, 80, 10);
  pane.before(header);
  expect(result.painted()).toBe(false);
  header.remove();
  marks[0].getBoundingClientRect = () => new DOMRect(18, 24.63, 30, 15);
  expect(result.painted()).toBe(true);
  marks[0].hidden = true;
  expect(result.painted()).toBe(false);
  marks[0].hidden = false;
  marks[0].dataset.findMatch = '3';
  expect(result.painted()).toBe(false);
  marks[0].dataset.findMatch = '2';
  marks[0].getBoundingClientRect = () => new DOMRect(20, 24, 30, 15);
  expect(result.painted()).toBe(false);
  marks[0].getBoundingClientRect = () => boxes[0];
  const clone = marks[1].cloneNode(true) as HTMLElement;
  clone.getBoundingClientRect = () => boxes[1];
  marks[1].replaceWith(clone);
  expect(result.painted()).toBe(false);
});

it.each(['focus', 'stale', 'hidden', 'folded', 'replaced', 'changed', 'owner', 'selection', 'clipped'])(
  'yields after closing Find on %s', reason => {
    const { pane, text, body, boxes, overlay, match } = fixture();
    const result = match()!;
    overlay.remove();
    const editor = document.body.appendChild(document.createElement('textarea'));
    const selection = document.getSelection()!;
    if (reason === 'focus') pane.addEventListener('focus', () => editor.focus(), { once: true });
    if (reason === 'hidden') body.setAttribute('aria-hidden', 'true');
    if (reason === 'folded') body.classList.add('is-folded');
    if (reason === 'replaced') text[2].replaceWith(text[2].cloneNode());
    if (reason === 'changed') text[1].data = 'new';
    if (reason === 'owner') body.dataset.findMessageId = 'different';
    if (reason === 'selection') {
      selection.selectAllChildren(text[0].parentElement!);
      expect(selection.toString()).toBe('first ');
    }
    if (reason === 'clipped') boxes[1].y = 125;
    result.select(() => reason !== 'stale');
    expect(selection.toString()).toBe(reason === 'selection' ? 'first ' : '');
    if (reason === 'focus') expect(document.activeElement).toBe(editor);
  },
);
