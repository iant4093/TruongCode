// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { createTranscriptScanner, FIND_HIGHLIGHT_LIMIT, FIND_PREVIEW_LIMIT } from '../lib/findDom';

const original = Object.getOwnPropertyDescriptor(Range.prototype, 'getClientRects');
const measured = vi.fn();
let content: HTMLDivElement;
let scroller: HTMLDivElement;
beforeEach(() => {
  measured.mockClear();
  Object.defineProperty(Range.prototype, 'getClientRects', {
    configurable: true,
    value(this: Range) {
      measured(this.toString());
      return [new DOMRect(40, 80, 12, 24)];
    },
  });
  scroller = document.createElement('div');
  content = document.createElement('div');
  scroller.append(content);
  document.body.append(scroller);
  Object.defineProperty(scroller, 'clientWidth', { value: 300 });
  scroller.getBoundingClientRect = () => new DOMRect(20, 40, 600, 500);
  scroller.scrollLeft = 3;
  scroller.scrollTop = 10;
});
afterEach(() => {
  scroller.remove();
  if (original) Object.defineProperty(Range.prototype, 'getClientRects', original);
  else Reflect.deleteProperty(Range.prototype, 'getClientRects');
});

it('aligns ranges at zoom without touching the current selection, including after a Unicode expansion', () => {
  content.innerHTML = '<div class="turn-bubble">İX</div><button>X</button><div aria-hidden="true">X</div>' +
    '<textarea>X</textarea><div hidden>X</div><div style="display:none">X</div>' +
    '<details><summary>Show</summary><p>X</p></details>';
  const keep = document.createRange();
  keep.selectNodeContents(content.firstChild!);
  window.getSelection()!.removeAllRanges();
  window.getSelection()!.addRange(keep);
  const before = content.innerHTML;
  const scan = createTranscriptScanner('x');
  const hidden = scan(content, scroller, 0, false);
  expect(hidden).toEqual({ total: 1, previews: [], rects: [{ index: 0, left: 13, top: 30, width: 6, height: 12 }] });
  expect(measured).toHaveBeenCalledExactlyOnceWith('X');
  expect(window.getSelection()?.toString()).toBe('İX');
  expect(content.innerHTML).toBe(before);
  content.querySelector('details')!.open = true;
  expect(scan(content, scroller, 0, true).previews).toEqual([
    { index: 0, source: 'Prompt', before: 'İ', match: 'X', after: '' },
    { index: 1, source: 'Message', before: '', match: 'X', after: '' },
  ]);
});

it('counts new, changed and deleted nodes and never shows an earlier reply after replacement', () => {
  const scan = createTranscriptScanner('cafe');
  const stream = document.createTextNode('café');
  content.append(stream);
  expect(scan(content, scroller, 0, true).total).toBe(1);
  stream.appendData(' cafe\u0301');
  content.append(document.createTextNode('cafe'));
  expect(scan(content, scroller, 2, true).previews.map((p) => p.match)).toEqual(['café', 'cafe\u0301', 'cafe']);
  stream.remove();
  expect(scan(content, scroller, 2, true).previews.map((p) => p.index)).toEqual([0]);
  content.replaceChildren();
  expect(scan(content, scroller, 0, true)).toEqual({ total: 0, rects: [], previews: [] });
});

it('keeps dense-search counts and late navigation exact with bounded layout and snippet work', () => {
  const count = 50_000;
  content.textContent = 'X'.repeat(count);
  const scan = createTranscriptScanner('x');
  const result = scan(content, scroller, count - 1, true);
  expect(result.total).toBe(count);
  expect(result.rects).toHaveLength(FIND_HIGHLIGHT_LIMIT);
  expect(result.rects.at(-1)?.index).toBe(count - 1);
  expect(measured).toHaveBeenCalledTimes(FIND_HIGHLIGHT_LIMIT);
  expect(result.previews).toHaveLength(FIND_PREVIEW_LIMIT);
  expect(result.previews.at(-1)?.before).toBe('…' + 'X'.repeat(44));
  expect(result.previews.at(-1)?.after).toBe('');
});
