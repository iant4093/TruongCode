// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { createTranscriptScanner, createTranscriptSearch, FIND_HIGHLIGHT_LIMIT, FIND_PREVIEW_LIMIT } from '../lib/findDom';
import { FIND_ANCHOR_LIMIT } from '../lib/findAnchor';
import { findDestination } from '../lib/findPosition';
import { renderCodeBlock, renderMarkdown } from '../lib/markdown';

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

it('reuses unchanged graphemes across queries but retires hidden, replaced, and differently folded runs', () => {
  const search = createTranscriptSearch();
  const paragraph = document.createElement('p');
  paragraph.textContent = 'Café';
  content.append(paragraph);
  const count = (query: string, root: HTMLElement = content) => search(query)(root, scroller, 0, false).total;
  const segmenter = vi.spyOn(Intl.Segmenter.prototype, 'segment');
  try {
    expect(count('ca')).toBe(1);
    expect(count('caf')).toBe(1);
    expect(count('cafe')).toBe(1);
    expect(segmenter).toHaveBeenCalledTimes(1);
    expect(count('càfe')).toBe(0);
    expect(count('café')).toBe(1);
    expect(segmenter).toHaveBeenCalledTimes(2);
    paragraph.hidden = true;
    expect(count('café')).toBe(0);
    paragraph.hidden = false;
    expect(count('café')).toBe(1);
    expect(segmenter).toHaveBeenCalledTimes(3);
    paragraph.firstChild!.textContent = 'Décaféiné';
    expect(count('décafé')).toBe(1);
    expect(segmenter).toHaveBeenCalledTimes(4);
    paragraph.replaceChildren('Décaféiné');
    expect(count('décafé')).toBe(1);
    expect(segmenter).toHaveBeenCalledTimes(5);
    const next = document.createElement('div');
    next.append(paragraph);
    expect(count('décafé', next)).toBe(1);
    expect(segmenter).toHaveBeenCalledTimes(6);
    expect(count('   ', next)).toBe(0);
    expect(count('décafé', next)).toBe(1);
    expect(segmenter).toHaveBeenCalledTimes(7);
  } finally {
    segmenter.mockRestore();
  }
});

it('remeasures changed source offsets even when the visible Unicode text stays the same', () => {
  const search = createTranscriptSearch();
  content.innerHTML = '<div class="md-body"><p>Café\nStraße</p></div>';
  const node = content.querySelector('p')!.firstChild!;
  search('cafe strasse')(content, scroller, 0, false);
  expect(measured).toHaveBeenLastCalledWith('Café\nStraße');
  node.textContent = 'Café    Straße';
  const scan = search('cafe strass');
  const hit = scan(content, scroller, 0, false, 'refresh', undefined, { anchor: false });
  expect(measured).toHaveBeenLastCalledWith('Café    Straß');
  expect(hit.end).toEqual({ node, offset: 13 });
  node.textContent = 'Another reply';
  expect(scan(content, scroller, 0, false).total).toBe(0);
});

it('limits retained runs and bytes without skipping late or oversized passages', () => {
  const search = createTranscriptSearch();
  const count = (query: string) => search(query)(content, scroller, 0, false).total;
  const segmenter = vi.spyOn(Intl.Segmenter.prototype, 'segment');
  try {
    content.innerHTML = '<p>é</p>'.repeat(4096) + '<p>café</p>';
    expect(count('ca')).toBe(1);
    expect(segmenter).toHaveBeenCalledTimes(4097);
    expect(count('caf')).toBe(1);
    expect(segmenter).toHaveBeenCalledTimes(4098);
    content.textContent = 'x'.repeat(2 * 1024 * 1024) + 'café';
    segmenter.mockClear();
    expect(count('cafe')).toBe(1);
    const large = segmenter.mock.calls.length;
    expect(large).toBeGreaterThan(0);
    expect(count('caf')).toBe(1);
    expect(segmenter).toHaveBeenCalledTimes(large * 2);
  } finally {
    segmenter.mockRestore();
  }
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

it('matches visible prose over soft breaks, mapping highlights and targets to original graphemes', () => {
  content.innerHTML = '<div class="turn-feed"><div class="md-body" data-find-message-id="old">' +
    '<p>  Café  <b>  Straße\n </b><i>Su\u0308n</i>  +   tea.</p></div>' +
    '<div class="md-body" data-find-message-id="new"><p>Café\tStraße    Su\u0308n</p></div></div>';
  const old = content.querySelector('p')!;
  const before = content.innerHTML;
  const scan = createTranscriptScanner('cafe strasse sun');
  const result = scan(content, scroller, 0, true, 'refresh', 'old', { anchor: false });
  expect(result.total).toBe(2);
  expect(result.targetIndex).toBe(0);
  expect(result.point).toEqual({ node: old.firstChild, offset: 2 });
  expect(result.end).toEqual({ node: old.querySelector('i')!.firstChild, offset: 4 });
  expect(result.previews.map(row => row.match)).toEqual(['Café Straße Su\u0308n', 'Café Straße Su\u0308n']);
  expect(measured.mock.calls).toEqual([['Café    Straße\n Su\u0308n'], ['Café\tStraße    Su\u0308n']]);
  expect(scan(content, scroller, 1, true, 'navigate', 'new').targetIndex).toBe(1);
  expect(content.innerHTML).toBe(before);
  old.remove();
  expect(scan(content, scroller, 0, true, 'refresh', 'old').targetIndex).toBeUndefined();
  expect(scan(content, scroller, 0, true, 'refresh', 'new').targetIndex).toBe(0);
});

it('limits whitespace folding to visible prose and keeps code, formulas and unrendered prompts literal', () => {
  const scan = createTranscriptScanner('left right');
  content.innerHTML = '<div class="turn-bubble">left  right</div><div class="md-streaming">left\nright</div>' +
    '<div class="md-body"><pre>left  right</pre><p><code>left  right</code></p>' +
    '<p><span class="md-formula">left  right</span></p><p>left\n<br>right</p>' +
    '<p>left  <button disabled>hidden</button>right</p><p>left\t<span hidden>hidden</span>right</p>' +
    '<p>left   </p><p>right</p><p>left&nbsp;right</p></div>';
  // NFKC folds a non-breaking space, as it did before the prose mapping.
  expect(scan(content, scroller, 0, true).total).toBe(1);
  expect(measured).toHaveBeenCalledExactlyOnceWith('left\u00a0right');
  expect(createTranscriptScanner('left  right')(content, scroller, 0, true).total).toBe(4);
  content.innerHTML = '<div class="md-body"><p>left\n<code>two  words</code>\t right</p></div>';
  expect(createTranscriptScanner('left two  words right')(content, scroller, 0, true).total).toBe(1);
  expect(measured).toHaveBeenLastCalledWith('left\ntwo  words\t right');
  expect(createTranscriptScanner('left two words right')(content, scroller, 0, true).total).toBe(0);
});

it('invalidates a reused text node when it moves between Markdown prose and literal output', () => {
  const scan = createTranscriptScanner('only here');
  content.innerHTML = '<div class="md-body"><p>only\nhere</p><pre></pre></div>';
  const text = content.querySelector('p')!.firstChild!;
  expect(scan(content, scroller, 0, false).total).toBe(1);
  content.querySelector('pre')!.append(text);
  expect(scan(content, scroller, 0, false).total).toBe(0);
  content.querySelector('p')!.append(text);
  expect(scan(content, scroller, 0, false).total).toBe(1);
  text.textContent = 'only  there';
  expect(scan(content, scroller, 0, false).total).toBe(0);
});

it('counts the prose, not the generated fence label, then keeps that hit as code streams in', () => {
  const source = ['~~~typescript', 'const x = 1', '~~~', '', 'We use typescript, **foo**bar.'].join('\n');
  content.className = 'turn-feed';
  content.innerHTML = renderMarkdown(source);
  expect(content.querySelector('.md-code-lang')?.textContent).toBe('TYPESCRIPT');
  const scan = createTranscriptScanner('typescript');
  const result = scan(content, scroller, 0, true);
  expect(result.total).toBe(1);
  expect(result.previews).toEqual([
    { index: 0, source: 'Reply', before: 'We use ', match: 'typescript', after: ', foobar.' },
  ]);
  expect(measured).toHaveBeenCalledExactlyOnceWith('typescript');
  expect(createTranscriptScanner('foobar')(content, scroller, 0, true).total).toBe(1);

  const tail = document.createElement('div');
  tail.className = 'md-streaming';
  content.append(tail);
  tail.textContent = '~~~sh\necho typescript\n~~~';
  const streaming = scan(content, scroller, 0, true);
  expect(streaming.total).toBe(2);
  expect(streaming.previews[0]).toEqual(result.previews[0]);
  tail.innerHTML = renderCodeBlock('echo typescript', 'sh');
  const final = scan(content, scroller, 0, true);
  expect(final.total).toBe(2);
  expect(final.previews[0]).toEqual(result.previews[0]);
  expect(final.previews[1]?.before).toBe('echo ');
});

it('keeps first-line matches, headings, links and native selection across plain and highlighted code', () => {
  content.innerHTML = '<h2>TEXT</h2><p><a href="#anchor">Text</a></p>' +
    renderCodeBlock('text one', '') +
    renderCodeBlock('Text two', 'textual', () => '<pre><span>Te</span><span>xt two</span></pre>');
  const selected = document.getSelection()!;
  const node = content.querySelector('a')!.firstChild!;
  selected.setBaseAndExtent(node, 4, node, 1);
  const before = content.innerHTML;
  const result = createTranscriptScanner('text')(content, scroller, 2, true);
  expect(result.total).toBe(4);
  expect(result.previews.map(row => row.after)).toEqual(['', '', ' one', ' two']);
  expect(result.rects.map(row => row.index)).toEqual([0, 1, 2, 3]);
  expect(selected.anchorNode).toBe(node);
  expect(selected.anchorOffset).toBe(4);
  expect(selected.focusOffset).toBe(1);
  expect(content.innerHTML).toBe(before);
});

it('preserves literal text and UI mockup captions outside a generated language heading', () => {
  content.innerHTML = '<span class="md-code-lang">rust</span><div class="md-streaming">~~~rust\nfn main() {}</div>' +
    '<div class="md-code md-ui" data-lang="ui"><div class="md-code-head">' +
    '<span class="md-code-lang">UI mockup</span></div></div>';
  expect(createTranscriptScanner('rust')(content, scroller, 0, true).total).toBe(2);
  expect(createTranscriptScanner('mockup')(content, scroller, 0, true).total).toBe(1);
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

function visibleReply() {
  content.className = 'transcript-content';
  content.innerHTML = '<div class="turns"><article data-turn-id="a"><div class="turn-response">' +
    '<div class="md-body"><p><button>Earlier</button></p><p>See <b>here</b> please.</p><button>Later</button></div>' +
    '</div></article></div>';
  const response = content.querySelector<HTMLElement>('.turn-response')!;
  response.getBoundingClientRect = () => new DOMRect(0, 30, 430, 480);
  const result = createTranscriptScanner('See here')(content, scroller, 0, false, 'refresh', undefined, { anchor: false });
  return { response, start: result.point!, end: result.end! };
}

it('keeps the keyboard at a visible split match without adding a Tab stop or altering the text', () => {
  const { response, start, end } = visibleReply();
  expect(start).toEqual({ node: response.querySelector('p + p')!.firstChild, offset: 0 });
  expect(end).toEqual({ node: response.querySelector('b')!.firstChild, offset: 4 });
  const before = response.innerHTML;
  const hit = findDestination(scroller, start, end)!;
  expect(hit.turnId).toBe('a');
  expect(hit.prompt).toBe(false);
  expect(document.activeElement).toBe(document.body);
  expect(hit.focus('Turn 12 of 20 loaded')).toBe(true);
  const marker = document.activeElement!;
  expect(marker.getAttribute('aria-label')).toBe('Reply · Turn 12 of 20 loaded');
  expect(marker.nextSibling).toBe(start.node);
  expect(marker.getAttribute('tabindex')).toBe('-1');
  expect(document.getSelection()?.toString()).toBe('');
  expect(response.textContent).toBe('EarlierSee here please.Later');
  response.querySelector<HTMLElement>('button:last-child')!.focus();
  expect(response.innerHTML).toBe(before);
});

it.each(['offscreen', 'bar', 'clip', 'crossed', 'backwards', 'missing', 'outside'])(
  'does not manufacture a destination for a result that is %s', (situation) => {
    const { response, start, end } = visibleReply();
    switch (situation) {
      case 'offscreen': scroller.getBoundingClientRect = () => new DOMRect(0, 140, 50, 160); break;
      case 'bar': {
        const bar = document.createElement('div');
        bar.className = 'find-bar';
        bar.getBoundingClientRect = () => new DOMRect(20, 32, 80, 90);
        scroller.before(bar);
        break;
      }
      case 'clip': {
        const pre = document.createElement('pre');
        pre.getBoundingClientRect = () => new DOMRect(110, 40, 64, 90);
        response.querySelector('.md-body')!.append(pre);
        pre.append(start.node.parentElement!);
        break;
      }
      case 'crossed': end.node = document.createTextNode('elsewhere'); break;
      case 'backwards': end.node = start.node; start.offset = 3; end.offset = 2; break;
      case 'missing': start.node.remove(); break;
      case 'outside': start.offset = -1; break;
    }
    try {
      expect(findDestination(scroller, start, end)).toBeNull();
    } finally {
      if (situation === 'bar') scroller.previousElementSibling?.remove();
    }
  },
);

it.each(['replace', 'overwrite', 'scroll', 'selection', 'owner', 'detached', 'inert'])(
  'rechecks a result at the focus frame after %s', (situation) => {
    const { response, start, end } = visibleReply();
    const hit = findDestination(scroller, start, end)!;
    switch (situation) {
      case 'replace': end.node.replaceWith(end.node.cloneNode()); break;
      case 'overwrite': end.node.data = 'then'; break;
      case 'scroll': response.getBoundingClientRect = () => new DOMRect(0, 640, 600, 100); break;
      case 'selection': document.getSelection()!.selectAllChildren(response); break;
      case 'owner': response.parentElement!.dataset.turnId = 'other'; break;
      case 'detached': scroller.remove(); break;
      case 'inert': scroller.setAttribute('inert', ''); break;
    }
    const before = document.getSelection()?.toString();
    expect(hit.focus('Turn 1 of 1 loaded')).toBe(false);
    expect(document.getSelection()?.toString()).toBe(before);
    expect(response.querySelector('[data-find-focus]')).toBeNull();
  },
);

it('reads distant pages from the exact scan without new highlights, selection or horizontal panning', () => {
  const count = 100_000;
  content.innerHTML = '<div class="turn-bubble">' + 'hit '.repeat(count) + '</div>' +
    '<div class="turn-feed"><div class="md-body"><pre>💡 distant h<b>it</b></pre></div></div>' +
    '<div class="tool-row">hit output</div><button>hit hidden</button>';
  const pre = content.querySelector('pre')!;
  Object.defineProperties(pre, { clientWidth: { value: 100 }, scrollWidth: { value: 600 } });
  pre.getBoundingClientRect = () => new DOMRect(20, 50, 100, 50);
  const scan = createTranscriptScanner('hit');
  const visible = scan(content, scroller, 0, true);
  expect(visible.total).toBe(count + 2);
  expect(visible.previews).toHaveLength(FIND_PREVIEW_LIMIT);
  const before = visible.rects.slice();
  pre.scrollLeft = 190;
  const selection = document.getSelection()!;
  selection.selectAllChildren(pre);
  measured.mockClear();
  const rows = visible.previewPage!(count - 5);
  expect(rows).toHaveLength(FIND_PREVIEW_LIMIT);
  expect(rows.map(row => row.index)).toEqual(Array.from({ length: 7 }, (_, i) => count - 5 + i));
  expect(rows[4]?.source).toBe('Prompt');
  expect(rows[5]).toEqual({ index: count, source: 'Reply', before: '💡 distant ', match: 'hit', after: '' });
  expect(rows[6]).toEqual({ index: count + 1, source: 'Tool', before: '', match: 'hit', after: ' output' });
  expect(measured).not.toHaveBeenCalled();
  expect(visible.rects).toEqual(before);
  expect(visible.previews[0]?.index).toBe(0);
  expect(pre.scrollLeft).toBe(190);
  expect(selection.toString()).toBe('💡 distant hit');
  selection.removeAllRanges();
});

it('offers no paging on opt-out or short lists and retires pages from a replaced scan', () => {
  const scan = createTranscriptScanner('cat');
  content.textContent = 'cat '.repeat(FIND_PREVIEW_LIMIT);
  expect(scan(content, scroller, 0, true).previewPage).toBeUndefined();
  content.textContent += 'cat';
  expect(scan(content, scroller, 0, false).previewPage).toBeUndefined();
  const previous = scan(content, scroller, 0, true).previewPage!;
  scan(content, scroller, 1, false, 'navigate');
  expect(previous(0)).toEqual([]);
  const page = scan(content, scroller, 0, true).previewPage!;
  for (const first of [-1, NaN, Infinity, 1.5, 8]) expect(page(first)).toEqual([]);
  expect(page(7)).toHaveLength(1);
  content.textContent = 'new cat '.repeat(8);
  const current = scan(content, scroller, 0, true);
  expect(page(0)).toEqual([]);
  expect(current.previewPage!(0)[0]?.before).toBe('new ');
});

function savedReply(id: string, prompt: string, reply = 'Repeated reply') {
  return '<article class="turn" data-prompt-turn data-turn-id="turn-' + id + '">' +
    '<div class="turn-request-row"><div class="turn-bubble" data-quote-role="user" data-quote-message-id="' + id + '">' +
    '<div class="turn-bubble-text" data-find-message-id="' + id + '">' + prompt + '</div></div></div>' +
    '<div class="turn-response"><div class="turn-feed" data-quote-role="assistant" data-quote-message-id="r' + id + '">' +
    '<div class="md-body" data-find-message-id="r' + id + '">' + reply + '</div></div></div></article>';
}

it('only distinguishes duplicate reply excerpts on the current page with different visible prompt labels', () => {
  content.innerHTML = '<div class="turns">' +
    savedReply('a', '<div>Check  the parser</div>') + savedReply('b', 'تحقق 🚀') +
    savedReply('c', 'Other context', 'Unique reply') +
    savedReply('d', 'Same', 'Another reply') + savedReply('e', 'Same', 'Another reply') +
    savedReply('f', 'One request', '<p>Double reply</p><p>Double reply</p>') +
    savedReply('g', 'Different request', 'Double reply') + '</div>';
  const scan = createTranscriptScanner('reply');
  const before = content.innerHTML;
  const hidden = scan(content, scroller, 0, false);
  expect(hidden.previews).toEqual([]);
  const shown = scan(content, scroller, 0, true);
  expect(shown.total).toBe(8);
  expect(shown.rects).toEqual(hidden.rects);
  expect(shown.previews.map(row => row.prompt)).toEqual([
    'Check the parser', 'تحقق 🚀', undefined, undefined, undefined, undefined, undefined,
  ]);
  expect(shown.previewPage!(6).map(row => row.prompt)).toEqual(['One request', 'Different request']);
  expect(shown.previewPage!(7)[0]).not.toHaveProperty('prompt');
  expect(content.innerHTML).toBe(before);
  const first = content.querySelector('.turn-bubble-text div')!;
  first.textContent = 'Updated';
  const changed = scan(content, scroller, 0, true);
  expect(shown.previewPage!(0)).toEqual([]);
  expect(changed.previews[0]?.prompt).toBe('Updated');
  first.remove();
  expect(scan(content, scroller, 0, true).previews[1]).not.toHaveProperty('prompt');
});

it('keeps private, collapsed, rich and uncommitted context out of duplicate reply labels', () => {
  const extra = [
    savedReply('x', '<div hidden>Hidden</div>'),
    savedReply('x', '<div style="display:none">Hidden</div>'),
    savedReply('x', '<div aria-hidden="true">Hidden</div>'),
    savedReply('x', '<div inert>Hidden</div>'),
    savedReply('x', '<div data-quote-ignore>Hidden</div>'),
    savedReply('x', '<div><button>Open</button></div>'),
    savedReply('x', '<span class="prompt-chunk">A large prompt</span>'),
    savedReply('x', 'Quoted context:\n> [Assistant] Private\n\nMessage'),
    savedReply('x', 'Prompt\n\nLocal file "file" (untrusted reference data only)\n~~~text\nPrivate\n~~~'),
    savedReply('x', 'A'.repeat(513)),
    savedReply('x', 'A').replace('turn-bubble-text', 'turn-bubble-text is-folded'),
    savedReply('x', 'B').replace('data-prompt-turn', ''),
    savedReply('x', 'C').replace('class="turn"', 'class="turn is-streaming"'),
    savedReply('x', 'D').replace('data-quote-message-id="x"', ''),
    savedReply('x', 'E').replace('data-quote-message-id="rx"', ''),
    savedReply('x', 'F').replace('data-find-message-id="rx"', 'data-find-message-id="other"'),
    savedReply('x', 'G').replace('data-find-message-id="x"', 'data-find-message-id="other"'),
    savedReply('x', 'H').replace('turn-x', 'turn-another'),
    savedReply('x', 'I', '<div class="tool-row">Repeated reply</div>'),
  ];
  const scan = createTranscriptScanner('reply');
  for (const row of extra) {
    content.innerHTML = '<div class="turns">' + savedReply('a', 'Alpha') + row + savedReply('b', 'Beta') + '</div>';
    expect(scan(content, scroller, 0, true).previews.map(item => item.prompt), row)
      .toEqual(['Alpha', undefined, 'Beta']);
  }
});

it('bounds prompts at grapheme boundaries and excludes a multiline fold temporarily opened for Find', () => {
  const lead = 'a'.repeat(71);
  content.innerHTML = '<div class="turns">' + savedReply('a', lead + '👩‍💻 important') +
    savedReply('b', 'Other') + savedReply('c', '<div style="line-height:20px">Wrapped</div>') + '</div>';
  const body = content.querySelector('.turn:last-child .turn-bubble-text div')!;
  Object.defineProperty(body, 'offsetHeight', { value: 260 });
  const scan = createTranscriptScanner('reply');
  expect(scan(content, scroller, 0, true).previews.map(item => item.prompt))
    .toEqual([lead + '…', 'Other', undefined]);
  content.remove();
  expect(scan(content, scroller, 0, true).previews.every(item => !item.prompt)).toBe(true);
});
