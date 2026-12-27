// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { jumpToReaderHeading, readerHeadings, rememberReadingPoint } from '../lib/readerOutline';
import { indexMarkdown } from '../lib/markdownFind';
import { searchFile } from '../lib/fileSearch';

let viewport: HTMLDivElement;
let root: HTMLDivElement;

beforeEach(() => {
  viewport = document.createElement('div');
  viewport.className = 'file-preview-scroll';
  root = document.createElement('div');
  root.dataset.markdownPreview = '';
  viewport.appendChild(root);
  document.body.appendChild(viewport);
});
afterEach(() => {
  viewport.remove();
  vi.restoreAllMocks();
});

it('indexes visible heading text only, through inline code and safe formatting', () => {
  root.innerHTML = '<h2>A <code>X</code> <a href="#not-in-label">雪</a><button>ignore</button></h2>' +
    '<h2 hidden>hidden</h2><div inert><h3>blocked</h3></div><pre><h3>code</h3></pre>' +
    '<aside aria-hidden="true"><h2>Hidden subtree</h2></aside><button><h3>control</h3></button>' +
    '<div data-md-mermaid><h2>diagram</h2></div><h5>Check <em>this</em></h5>' +
    '<h2><span class="sr-only">hidden label</span></h2><h6>!!!</h6>';
  expect(readerHeadings(root).rows.map(({ level, number, label }) => [level, number, label]))
    .toEqual([[2, 1, 'A X 雪'], [5, 2, 'Check this'], [6, 3, '!!!']]);
  root.hidden = true;
  expect(readerHeadings(root).rows).toEqual([]);
  root.hidden = false;
  delete root.dataset.markdownPreview;
  expect(readerHeadings(root).rows).toEqual([]);
  root.dataset.htmlReader = '';
  expect(readerHeadings(root).rows).toHaveLength(3);
  root.remove();
  expect(readerHeadings(root).rows).toEqual([]);
});

it('lands on the exact duplicate using zoomed local coordinates and rejects replaced, edited or hidden nodes', () => {
  root.innerHTML = '<h1>Same</h1><h2>Same</h2><h3>Same-1</h3>';
  const [, row] = readerHeadings(root).rows;
  viewport.scrollTop = 15;
  Object.defineProperty(viewport, 'currentCSSZoom', { value: 1.25 });
  vi.spyOn(viewport, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 25, 500, 300));
  vi.spyOn(row.element, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 525, 500, 30));
  expect(jumpToReaderHeading(root, row)).toBe(true);
  expect(document.activeElement).toBe(root.children[1]);
  expect(viewport.scrollTop).toBe(391);
  expect(viewport.scrollLeft).toBe(0);
  row.element.textContent = 'Changed';
  expect(jumpToReaderHeading(root, row)).toBe(false);
  row.element.textContent = 'Same';
  row.element.setAttribute('aria-hidden', 'true');
  expect(jumpToReaderHeading(root, row)).toBe(false);
  row.element.removeAttribute('aria-hidden');
  row.element.replaceWith(row.element.cloneNode(true));
  expect(jumpToReaderHeading(root, row)).toBe(false);
});

it('rejects a jump while an earlier heading has moved and the observer has not yet run', () => {
  root.innerHTML = '<h1>First</h1><h2>Stable text</h2>';
  const [, row] = readerHeadings(root).rows;
  root.querySelector('h1')!.remove();
  expect(jumpToReaderHeading(root, row)).toBe(false);
  expect(document.activeElement).not.toBe(row.element);
});

it('bounds text and count on huge inputs, keeping valid Unicode', () => {
  root.innerHTML = '<h1>' + 'x'.repeat(319) + '🌿'.repeat(200) + '</h1>' + '<h2>B</h2>'.repeat(1100);
  const index = readerHeadings(root);
  expect(index.rows).toHaveLength(1024);
  expect(index.truncated).toBe(true);
  expect(index.rows[0].label).toBe('x'.repeat(319) + '…');
});

it('keeps a visible Find match on screen in a reflowed paragraph without redisplaying a retired or scrolled-away hit', () => {
  root.innerHTML = '<div class="md-body"><p>one needle</p><p>another needle</p></div>';
  const index = indexMarkdown(root.querySelector<HTMLElement>('.md-body')!);
  const hits = searchFile(index.lines, 'needle');
  const match = { index, hits, current: 1 };
  const range = index.range(hits.at(1)!)!;
  const read = vi.spyOn(index, 'range').mockReturnValue(range);
  let top = 220;
  Object.defineProperty(range, 'getBoundingClientRect', { value: () => new DOMRect(48, top, 36, 14) });
  Object.defineProperties(viewport, {
    scrollHeight: { value: 3000 }, clientHeight: { value: 400 }, currentCSSZoom: { value: 1.25 },
  });
  vi.spyOn(viewport, 'getBoundingClientRect').mockReturnValue(new DOMRect(10, 80, 500, 500));
  const restore = rememberReadingPoint(root, match)!;
  expect(read).toHaveBeenCalledExactlyOnceWith(hits.at(1));
  top += 750;
  restore();
  expect(viewport.scrollTop).toBeCloseTo(600);
  // The current hit is out of view. Clicking Full width should now anchor
  // at the user's own reading position instead of dragging the page back.
  const manual = rememberReadingPoint(root, match)!;
  top = 200;
  manual();
  expect(viewport.scrollTop).toBeCloseTo(600);
  const replaced = rememberReadingPoint(root, match)!;
  top = 380;
  index.root.replaceChildren();
  replaced();
  expect(viewport.scrollTop).toBeCloseTo(600);
});

it('keeps a paragraph at the same offset during reflow without moving a retired or covered document', () => {
  root.innerHTML = '<p>First</p><p>Reading here</p>';
  const paragraph = root.querySelectorAll('p')[1];
  let top = 91;
  const saved = Object.getOwnPropertyDescriptor(document, 'elementFromPoint');
  const point = () => paragraph;
  Object.defineProperty(document, 'elementFromPoint', { configurable: true, value: point });
  try {
    Object.defineProperties(viewport, {
      scrollHeight: { value: 1600 }, clientHeight: { value: 600 }, currentCSSZoom: { value: 1.1 },
    });
    vi.spyOn(paragraph, 'getBoundingClientRect').mockImplementation(() => new DOMRect(0, top, 500, 85));
    viewport.scrollTop = 400;
    const restore = rememberReadingPoint(root)!;
    top += 110;
    restore();
    expect(viewport.scrollTop).toBeCloseTo(500);
    root.setAttribute('inert', '');
    top += 220;
    restore();
    expect(viewport.scrollTop).toBeCloseTo(500);
    root.remove();
    restore();
    expect(viewport.scrollTop).toBeCloseTo(500);
  } finally {
    if (saved) Object.defineProperty(document, 'elementFromPoint', saved);
    else Reflect.deleteProperty(document, 'elementFromPoint');
  }
});

it('keeps the top and bottom pinned, with proportional fallback for empty space', () => {
  let height = 1600;
  Object.defineProperties(viewport, { scrollHeight: { get: () => height }, clientHeight: { value: 600 } });
  for (const [before, after] of [[0, 0], [500, 250], [1000, 500]]) {
    height = 1600;
    viewport.scrollTop = before;
    const restore = rememberReadingPoint(root)!;
    height = 1100;
    restore();
    expect(viewport.scrollTop).toBe(after);
  }
});
