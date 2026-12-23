// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { createTranscriptScanner, FIND_HIGHLIGHT_LIMIT, FIND_PREVIEW_LIMIT } from '../lib/findDom';
import { FIND_ANCHOR_LIMIT } from '../lib/findAnchor';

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

it('uses the exact CSS zoom for distant highlights instead of a rounded scrollbar width', () => {
  Object.defineProperty(scroller, 'currentCSSZoom', { value: 0.9 });
  scroller.getBoundingClientRect = () => new DOMRect(20, 40, 270.44, 500);
  Object.defineProperty(Range.prototype, 'getClientRects', {
    configurable: true, value: () => [new DOMRect(38, 18040, 18, 9)],
  });
  content.textContent = 'Needle';
  const scan = createTranscriptScanner('needle')(content, scroller, 0, true);
  expect(scan.rects).toEqual([{ index: 0, left: 23, top: 20010, width: 20, height: 10 }]);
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

it('matches phrases across emphasis, links and code spans with DOM ranges in source UTF-16 units', () => {
  content.innerHTML = '<div class="turn-feed"><p>💡 A <b>bold</b> <a href="#">link</a> and <code>syntax</code>.</p>' +
    '<pre><span>let </span><span>x</span> = <span>42</span>;</pre></div>';
  const before = content.innerHTML;
  const words = createTranscriptScanner('a bold link and syntax')(content, scroller, 0, true);
  expect(words.total).toBe(1);
  expect(words.previews).toEqual([{
    index: 0, source: 'Reply', before: '💡 ', match: 'A bold link and syntax', after: '.',
  }]);
  expect(measured).toHaveBeenCalledExactlyOnceWith('A bold link and syntax');
  const code = createTranscriptScanner('let x = 42')(content, scroller, 0, true);
  expect(code.total).toBe(1);
  expect(measured).toHaveBeenLastCalledWith('let x = 42');
  expect(content.innerHTML).toBe(before);
});

it('folds complete graphemes split by formatting, including a trailing combining mark', () => {
  content.innerHTML = '<p><b>Str</b>a<i>ß</i>e <em>cafe</em>\u0301!</p>';
  const result = createTranscriptScanner('strasse cafe')(content, scroller, 0, true);
  expect(result.previews[0]?.match).toBe('Straße cafe\u0301');
  expect(measured).toHaveBeenCalledExactlyOnceWith('Straße cafe\u0301');
});

it('does not invent a phrase across controls, hidden fragments, paragraphs or collapsed details', () => {
  const scan = createTranscriptScanner('left right');
  for (const boundary of [
    '<br>', '<button>ignored</button>', '<img alt="ignored">', '<span hidden>secret</span>',
    '<span style="display:none">secret</span>', '<i aria-hidden="true">secret</i>',
    '<span class="sr-only">secret</span>', '<details>secret</details>', '</div><div>',
  ]) {
    content.innerHTML = '<div>left ' + boundary + 'right</div>';
    expect(scan(content, scroller, 0, true).total, boundary).toBe(0);
  }
  content.innerHTML = '<details><summary>left <b>right</b></summary>left <b>right</b></details>';
  expect(scan(content, scroller, 0, true).total).toBe(1);
  content.querySelector('details')!.open = true;
  expect(scan(content, scroller, 0, true).total).toBe(2);
});

it('does no empty-query work and reuses the text index only for clean movement in this root', () => {
  content.innerHTML = '<p>one <b>needle</b></p><p>two needle</p>';
  const matches = vi.spyOn(content.firstElementChild!, 'matches');
  expect(createTranscriptScanner('   ')(content, scroller, 0, true).total).toBe(0);
  expect(matches).not.toHaveBeenCalled();
  const scan = createTranscriptScanner('needle');
  const first = scan(content, scroller, 0, true);
  expect(first.total).toBe(2);
  expect(matches).toHaveBeenCalledOnce();
  matches.mockClear();
  scroller.getBoundingClientRect = () => new DOMRect(20, 10, 300, 500);
  const moved = scan(content, scroller, 1, true, 'navigate');
  expect(matches).not.toHaveBeenCalled();
  expect(moved.rects[1].top).not.toBe(first.rects[1].top);
  const replacement = document.createElement('div');
  replacement.textContent = 'other';
  expect(scan(replacement, scroller, 0, true, 'navigate').total).toBe(0);
  matches.mockRestore();
});

it('centers the bounded result window on the specified message, including inline splits', () => {
  const before = FIND_HIGHLIGHT_LIMIT + FIND_PREVIEW_LIMIT + 4;
  content.innerHTML = '<p>' + 'needle '.repeat(before) + '</p>' +
    '<div data-find-message-id="wanted"><p>ne<strong>ed</strong>le</p><p>needle</p></div>';
  const scan = createTranscriptScanner('needle');
  const target = scan(content, scroller, 0, true, 'refresh', 'wanted');
  expect(target.total).toBe(before + 2);
  expect(target.targetIndex).toBe(before);
  expect(target.rects).toHaveLength(FIND_HIGHLIGHT_LIMIT);
  expect(target.rects.some((item) => item.index === before)).toBe(true);
  expect(target.previews.some((item) => item.index === before && item.match === 'needle')).toBe(true);
  const next = scan(content, scroller, 0, true, 'navigate');
  expect(next.targetIndex).toBeUndefined();
  expect(next.rects[0]?.index).toBe(0);
});

it('refuses to redirect an absent or hidden result to unrelated visible text', () => {
  content.innerHTML = '<p>needle</p><div hidden data-find-message-id="hidden">needle</div>' +
    '<details><summary>Details</summary><p data-find-message-id="closed">needle</p></details>' +
    '<div data-find-message-id="zero">needle</div>';
  Object.defineProperty(Range.prototype, 'getClientRects', {
    configurable: true,
    value(this: Range) {
      return this.startContainer.parentElement?.dataset.findMessageId === 'zero' ? [] : [new DOMRect(1, 2, 3, 4)];
    },
  });
  const scan = createTranscriptScanner('needle');
  for (const id of ['absent', 'hidden', 'closed', 'zero', 'x]']) {
    expect(scan(content, scroller, 0, true, 'refresh', id).targetIndex).toBeUndefined();
  }
  expect(scan(content, scroller, 0, true).rects[0]?.index).toBe(0);
});

it.each(['table', 'pre'])('reveals only the active %s match at zoom, clips other hits and respects manual panning', (tag) => {
  const cells = ['hit', '<strong>hi</strong>t'].map((html, index) =>
    tag === 'table' ? '<td data-col="' + index + '">' + html + '</td>'
      : '<span data-col="' + index + '">' + html + '</span>');
  content.innerHTML = '<div class="md-body" data-find-message-id="target">' + (tag === 'table'
    ? '<table><tr>' + cells.join('') + '</tr></table>' : '<pre>' + cells.join(' ') + '</pre>') + '</div>';
  const port = content.querySelector(tag)!;
  Object.defineProperties(port, { clientWidth: { value: 100 }, scrollWidth: { value: 500 } });
  port.getBoundingClientRect = () => new DOMRect(60, 64, 200, 110);
  Object.defineProperty(Range.prototype, 'getClientRects', {
    configurable: true,
    value(this: Range) {
      const second = !!this.startContainer.parentElement!.closest('[data-col="1"]');
      const x = (second ? 458 : 78) - 2 * port.scrollLeft;
      return second ? [new DOMRect(x, 80, 16, 24), new DOMRect(x + 16, 80, 8, 24)]
        : [new DOMRect(x, 80, 24, 24)];
    },
  });
  const scan = createTranscriptScanner('hit');
  const selected = document.getSelection()!;
  selected.selectAllChildren(port);
  const before = selected.toString();
  const first = scan(content, scroller, 0, true);
  expect(first.total).toBe(2);
  expect(first.previews.map((p) => p.match)).toEqual(['hit', 'hit']);
  expect(first.rects).toEqual([{ index: 0, left: 32, top: 30, width: 12, height: 12 }]);
  const next = scan(content, scroller, 1, true, 'navigate');
  expect(port.scrollLeft).toBe(155);
  expect(next.rects).toEqual([
    { index: 1, left: 67, top: 30, width: 8, height: 12 },
    { index: 1, left: 75, top: 30, width: 4, height: 12 },
  ]);
  port.scrollLeft = 205;
  expect(scan(content, scroller, 1, false).rects).toEqual([
    { index: 1, left: 23, top: 30, width: 2, height: 12 },
    { index: 1, left: 25, top: 30, width: 4, height: 12 },
  ]);
  expect(port.scrollLeft).toBe(205);
  port.scrollLeft = 0;
  expect(scan(content, scroller, 1, false).rects).toEqual(first.rects);
  expect(port.scrollLeft).toBe(0);
  expect(scan(content, scroller, 0, false).rects).toEqual(first.rects);
  expect(scan(content, scroller, 1, false).rects).toEqual(next.rects);
  expect(scroller.scrollLeft).toBe(3);
  expect(selected.toString()).toBe(before);
});

it('pans to a specific message once and releases a removed scrollport on the same result index', () => {
  const scan = createTranscriptScanner('needle');
  const replace = () => {
    content.innerHTML = '<div class="md-body" data-find-message-id="wanted">' +
      '<table><tr><td>needle</td></tr></table></div>';
    const table = content.querySelector('table')!;
    Object.defineProperties(table, { clientWidth: { value: 120 }, scrollWidth: { value: 480 } });
    table.getBoundingClientRect = () => new DOMRect(80, 40, 240, 80);
    return table;
  };
  Object.defineProperty(Range.prototype, 'getClientRects', {
    configurable: true,
    value(this: Range) {
      const table = this.startContainer.parentElement!.closest('table')!;
      return [new DOMRect(600 - table.scrollLeft * 2, 70, 40, 20)];
    },
  });
  const first = replace();
  expect(scan(content, scroller, 0, false, 'refresh', 'wanted').targetIndex).toBe(0);
  expect(first.scrollLeft).toBe(210);
  first.scrollLeft = 1;
  expect(scan(content, scroller, 0, false).rects).toEqual([]);
  const next = replace();
  expect(scan(content, scroller, 0, false).rects).toHaveLength(1);
  expect(next.scrollLeft).toBe(210);
  expect(first.scrollLeft).toBe(1);
});

it('measures near a late visible occurrence without walking the rectangles of an entire reply', () => {
  const total = 100_000;
  const first = total - 700;
  content.textContent = 'hi '.repeat(total);
  Object.defineProperty(Range.prototype, 'getClientRects', {
    configurable: true,
    value(this: Range) {
      measured(this.startOffset);
      return [new DOMRect(60, 41 + (this.startOffset / 3 - first) * 30, 15, 20)];
    },
  });
  const scan = createTranscriptScanner('hi');
  const hit = scan(content, scroller, 0, true, 'refresh', undefined, { anchor: true });
  expect(hit.total).toBe(total);
  expect(hit.anchor).toEqual({ index: first, visible: true });
  expect(hit.rects).toHaveLength(FIND_HIGHLIGHT_LIMIT);
  expect(hit.previews[3]?.index).toBe(first);
  expect(hit.point?.node).toBe(content.firstChild);
  expect(hit.point?.offset).toBe(first * 3);
  expect(measured.mock.calls.length).toBeLessThanOrEqual(FIND_HIGHLIGHT_LIMIT + FIND_ANCHOR_LIMIT);
  measured.mockClear();
  const moved = scan(content, scroller, 7, false, 'navigate', undefined, { anchor: true, previous: hit.point });
  expect(moved.anchor).toBeUndefined();
  expect(moved.point?.offset).toBe(21);
  expect(measured.mock.calls.length).toBe(FIND_HIGHLIGHT_LIMIT);
});

it('tracks the same split text after a refinement renumbers it and releases replaced nodes', () => {
  const text = '<p>go home. go <b>now</b>. go <i>now</i>.</p>';
  content.innerHTML = text;
  const selected = document.getSelection()!;
  selected.selectAllChildren(content);
  const before = selected.toString();
  const hit = createTranscriptScanner('go')(content, scroller, 2, false, 'refresh', undefined, { anchor: false });
  const narrow = createTranscriptScanner('go now');
  const options = { anchor: true, previous: hit.point };
  const refined = narrow(content, scroller, 0, true, 'refresh', undefined, options);
  expect(refined.anchor).toEqual({ index: 1, visible: true });
  expect(refined.point?.node).toBe(hit.point?.node);
  expect(selected.toString()).toBe(before);
  content.innerHTML = text;
  expect(narrow(content, scroller, 0, true, 'refresh', undefined, options).anchor)
    .toEqual({ index: 0, visible: true });
});

it('chooses a painted hit outside the floating bar and visible nested columns without panning', () => {
  content.innerHTML = '<div class="md-body"><pre>foo foo foo foo</pre></div>';
  const port = content.querySelector('pre')!;
  Object.defineProperties(port, { clientWidth: { value: 100 }, scrollWidth: { value: 500 } });
  port.getBoundingClientRect = () => new DOMRect(60, 64, 200, 180);
  const bar = document.createElement('div');
  bar.className = 'find-bar';
  bar.getBoundingClientRect = () => new DOMRect(120, 50, 420, 60);
  scroller.before(bar);
  port.scrollLeft = 120;
  Object.defineProperty(Range.prototype, 'getClientRects', {
    configurable: true, value(this: Range) {
      if (this.startOffset === 0) return [new DOMRect(30, 70, 20, 18)];
      if (this.startOffset === 4) return [new DOMRect(140, 70, 20, 18)];
      if (this.startOffset === 8) return [new DOMRect(160, 70, 20, 18), new DOMRect(61, 110, 10, 18)];
      return [new DOMRect(101, 140, 30, 18)];
    },
  });
  try {
    const scan = createTranscriptScanner('foo');
    const hit = scan(content, scroller, 0, true, 'refresh', undefined, { anchor: true });
    expect(hit.anchor).toEqual({ index: 2, visible: true });
    expect(port.scrollLeft).toBe(120);
    expect(hit.rects.map((rect) => rect.index)).toEqual([1, 2, 2, 3]);
    expect(scroller.scrollTop).toBe(10);
  } finally { bar.remove(); }
});

it('retains explicit target ownership and degrades to ordinary navigation without geometry', () => {
  content.innerHTML = '<p>hit</p><p data-find-message-id="preferred">hit</p>';
  const scan = createTranscriptScanner('hit');
  const options = { anchor: true };
  const target = scan(content, scroller, 0, true, 'refresh', 'preferred', options);
  expect(target.anchor).toBeUndefined();
  expect(target.targetIndex).toBe(1);
  const missing = scan(content, scroller, 0, true, 'refresh', 'absent', options);
  expect(missing.targetIndex).toBeUndefined();
  expect(missing.anchor).toBeUndefined();
  expect(missing.point).toBeUndefined();
  expect(missing.rects).toEqual([]);
  Reflect.deleteProperty(Range.prototype, 'getClientRects');
  const noLayout = scan(content, scroller, 1, true, 'refresh', undefined, options);
  expect(noLayout.total).toBe(2);
  expect(noLayout.anchor).toBeUndefined();
  expect(noLayout.point?.node).toBe(content.lastChild!.firstChild);
});
