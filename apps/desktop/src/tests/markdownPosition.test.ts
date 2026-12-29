// @vitest-environment jsdom
import { afterEach, expect, it } from 'vitest';
import type { WorkspaceFileContent } from '../contract';
import { captureMarkdownPosition, markdownRevision, markdownScrollTop } from '../lib/markdownPosition';
import { rememberFilePosition, type FilePosition } from '../lib/fileTabs';

const file: WorkspaceFileContent = {
  path: 'src/help.md', name: 'help.md', dir: 'src', extension: 'md', language: 'Markdown',
  content: '# Guide', size: 7, mtime_ms: 123, binary: false, truncated: false,
  copy_ticket: 'eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee',
};
const revision = { size: 7, modified: 123 };

it('requires a complete labeled Markdown read with a valid ticket and timestamp', () => {
  expect(markdownRevision(file)).toEqual(revision);
  for (const change of [
    { size: 8 }, { mtime_ms: 0 }, { copy_ticket: undefined }, { copy_ticket: 'old' }, { truncated: true },
    { extension: 'txt' }, { path: 'src/help.txt', name: 'help.txt' }, { binary: true }, { dir: 'other' },
    { content: 'missing bytes' }, { content: '# G\0ide' },
  ]) expect(markdownRevision({ ...file, ...change })).toBeUndefined();
});

afterEach(() => document.body.replaceChildren());

function reader(step: number, zoom: number, count = 512) {
  const view = document.createElement('div');
  view.innerHTML = '<div data-markdown-preview><div class="md-body"><header></header><div class="md-body">' +
    '<div data-md-mermaid></div><div data-md-segment></div></div></div></div>';
  document.body.append(view);
  Object.defineProperty(view, 'currentCSSZoom', { value: zoom });
  view.getBoundingClientRect = () => new DOMRect(0, 40, 600, 320);
  const rect = (y: number, h: number) => new DOMRect(0, 40 + (y - view.scrollTop) * zoom, 600, h * zoom);
  const body = view.querySelector('.md-body .md-body')!;
  const segment = view.querySelector('[data-md-segment]')!;
  body.getBoundingClientRect = () => rect(20, count * step + 80);
  body.firstElementChild!.getBoundingClientRect = () => rect(20, 80);
  // The segment itself has no box, as in the real display: contents layout.
  let measures = 0;
  for (let i = 0; i < count; i++) {
    const row = document.createElement('p');
    row.getBoundingClientRect = () => { measures++; return rect(100 + i * step, step); };
    segment.append(row);
  }
  return { view, measured: () => measures };
}

it('tracks a wrapped block through frontmatter, diagrams, narrower columns and fractional zoom', () => {
  const before = reader(45, 1.2);
  before.view.scrollTop = 100 + 270 * 45 + 8;
  const saved = captureMarkdownPosition(before.view, revision);
  expect(saved).toMatchObject({ ...revision, indices: [1, 1, 270] });
  expect(saved?.offset).toBeCloseTo(-8);
  expect(before.measured()).toBeLessThan(16);
  const after = reader(82, 0.9);
  expect(markdownScrollTop(after.view, revision, saved)).toBeCloseTo(100 + 270 * 82 + 8);
  expect(after.measured()).toBe(1);
  expect(after.view.scrollTop).toBe(0);
});

it('does not revive changed files, stale geometry, hidden rows or an unscrolled preview', () => {
  const { view } = reader(45, 1, 10);
  expect(captureMarkdownPosition(view, revision)).toBeUndefined();
  view.scrollTop = 204;
  const saved = captureMarkdownPosition(view, revision)!;
  expect(markdownScrollTop(view, { ...revision, modified: 55 }, saved)).toBeUndefined();
  expect(markdownScrollTop(view, { ...revision, size: 8 }, saved)).toBeUndefined();
  expect(markdownScrollTop(view, undefined, saved)).toBeUndefined();
  expect(markdownScrollTop(view, revision, { ...saved, indices: [1, 1, 900] })).toBeUndefined();
  expect(markdownScrollTop(view, revision, { ...saved, offset: NaN })).toBeUndefined();
  view.setAttribute('inert', '');
  expect(markdownScrollTop(view, revision, saved)).toBeUndefined();
  view.remove();
  expect(markdownScrollTop(view, revision, saved)).toBeUndefined();
});

it('keeps only numeric reading hints under the existing position limit', () => {
  const { view } = reader(15, 1, 8);
  view.scrollTop = 123;
  const markdown = captureMarkdownPosition(view, revision);
  expect(markdown).toEqual({ size: 7, modified: 123, indices: [1, 1, 1], offset: -8 });
  const entries = new Map<string, FilePosition>();
  for (let i = 0; i < 65; i++) {
    rememberFilePosition(entries, String(i), { mode: 'preview', top: 123, left: 0, markdown });
  }
  expect(entries.size).toBe(64);
  expect(entries.has('0')).toBe(false);
  expect(entries.get('64')?.markdown).toEqual(markdown);
});
