// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { markdownHeadingSlug, retainMarkdownFocus, scrollToMarkdownHeading } from '../lib/markdownHeadings';

let viewer: HTMLDivElement;
let region: HTMLDivElement;
let block: HTMLDivElement;
let current: boolean;
let disconnect: () => void;

function element<T extends keyof HTMLElementTagNameMap>(tag: T, text = '') {
  const child = document.createElement(tag);
  child.textContent = text;
  return child;
}

function link(href: string) {
  const child = element('a', 'Usage');
  child.setAttribute('href', href);
  return child;
}

beforeEach(() => {
  vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  viewer = element('div');
  viewer.className = 'file-preview-scroll';
  region = element('div');
  block = element('div');
  block.className = 'md-body';
  viewer.append(region);
  region.append(block);
  document.body.append(viewer);
  current = true;
  disconnect = retainMarkdownFocus(region, () => current);
});

afterEach(() => {
  disconnect();
  viewer.remove();
  vi.restoreAllMocks();
});

it('matches case per Unicode character and retains single spaces, underscores and existing hyphens', () => {
  expect(markdownHeadingSlug('  ÜBER API_v2 — αΣ  前端! ')).toBe('über-api_v2--ασ--前端');
  expect(markdownHeadingSlug('a/b: C++ (#3)')).toBe('ab-c-3');
  expect(markdownHeadingSlug('Part-2 – १२३')).toBe('part-2--१२३');
});

it('skips code and diagram content, counts across segments and keeps duplicate hyphenated names unique', () => {
  const first = element('div');
  const diagram = element('div');
  const last = element('div');
  first.dataset.mdSegment = '';
  last.dataset.mdSegment = '';
  diagram.dataset.mdMermaid = '';
  const example = element('pre');
  example.append(element('h2', 'Usage'));
  first.append(element('h1', 'Usage'), element('h3', 'Usage-1'), example);
  diagram.append(element('h2', 'Usage'));
  const second = element('h4', 'Usage');
  const literal = element('h5', 'Usage-2');
  last.append(second, literal);
  block.append(first, diagram, last);
  expect(scrollToMarkdownHeading(region, 'Usage-2')).toBe(true);
  expect(document.activeElement).toBe(second);
  expect(scrollToMarkdownHeading(region, 'Usage-2-1')).toBe(true);
  expect(document.activeElement).toBe(literal);
  expect(scrollToMarkdownHeading(region, '"] .body, :root')).toBe(false);
  expect(scrollToMarkdownHeading(region, '!')).toBe(false);
  region.setAttribute('inert', '');
  expect(scrollToMarkdownHeading(region, 'Usage')).toBe(false);
  region.remove();
  expect(scrollToMarkdownHeading(region, 'Usage')).toBe(false);
});

it('preserves the exact focused occurrence during re-highlighting without activating a link', async () => {
  const old = link('#first');
  block.append(link('#first'), old);
  old.focus();
  const next = link('#first');
  const click = vi.fn();
  next.addEventListener('click', click);
  block.replaceChildren(link('#first'), next);
  await Promise.resolve();
  expect(document.activeElement).toBe(next);
  expect(click).not.toHaveBeenCalled();
});

it('keeps the landing heading focused without scrolling after the segment is highlighted', async () => {
  block.append(element('h1', 'Usage'));
  expect(scrollToMarkdownHeading(region, 'Usage')).toBe(true);
  viewer.scrollTop = 400;
  const next = element('h1', 'Usage');
  block.replaceChildren(next);
  await Promise.resolve();
  expect(document.activeElement).toBe(next);
  expect(next.tabIndex).toBe(-1);
  expect(viewer.scrollTop).toBe(400);
});

it.each(['owner', 'unmounted', 'inert', 'href', 'text', 'ordinal', 'other focus', 'blur'])(
  'never transfers focus after a change to %s', async (kind) => {
    const original = link('#usage');
    const next = link(kind === 'href' ? '#elsewhere' : '#usage');
    block.append(original);
    original.focus();
    if (kind === 'owner') current = false;
    if (kind === 'unmounted') disconnect();
    if (kind === 'inert') viewer.setAttribute('inert', '');
    if (kind === 'text') next.textContent = 'Elsewhere';
    if (kind === 'blur') vi.mocked(document.hasFocus).mockReturnValue(false);
    if (kind === 'other focus') {
      const button = element('button');
      viewer.append(button);
      button.focus();
    }
    if (kind === 'ordinal') block.replaceChildren(element('h2', 'Not this heading'), next);
    else block.replaceChildren(next);
    await Promise.resolve();
    expect(document.activeElement).not.toBe(next);
  },
);
