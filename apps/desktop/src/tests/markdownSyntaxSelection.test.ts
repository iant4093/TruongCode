// @vitest-environment jsdom
import { act, createElement, StrictMode } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { MarkdownView } from '../components/MarkdownView';
import { createTranscriptScanner } from '../lib/findDom';
import { APPEARANCE_CHANGE_EVENT } from '../lib/preferences';

const grammar = vi.hoisted(() => ({
  loaded: false,
  paint: 'first',
  finish: () => {},
  ready: Promise.resolve(true),
}));

vi.mock('../lib/highlight', async (original) => ({
  ...await original<typeof import('../lib/highlight')>(),
  isHighlighterReady: () => grammar.loaded,
  ensureHighlighter: () => grammar.ready,
  highlightCode: (code: string) => '<pre><code class="' + grammar.paint + '">' + code + '</code></pre>',
}));

const source = '~~~typescript\nconst n = 1;\n~~~\n\nWe use typescript. [Read](note.md)';
let host: HTMLDivElement;
let root: Root;
const open = vi.fn();
const show = (text = source, id = 'one') => act(async () => {
  // A refreshed transcript supplies a fresh set of link owners, even when
  // the older reply's text has not changed.
  root.render(createElement(StrictMode, {}, createElement(MarkdownView, {
    text, findMessageId: id, siblingSource: { owner: () => undefined, current: () => true },
    navigation: { workspace: '/workspace', sessionId: 'chat', open },
  })));
});
const release = () => act(async () => {
  document.getSelection()!.removeAllRanges();
  document.dispatchEvent(new Event('selectionchange'));
});
const load = () => act(async () => { grammar.finish(); await grammar.ready; });

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  open.mockClear();
  grammar.loaded = false;
  grammar.paint = 'first';
  grammar.ready = new Promise(resolve => {
    grammar.finish = () => { grammar.loaded = true; resolve(true); };
  });
  host = document.createElement('div');
  host.className = 'turn-feed';
  document.body.append(host);
  root = createRoot(host);
});
afterEach(() => {
  act(() => root.unmount());
  document.getSelection()!.removeAllRanges();
  host.remove();
  vi.unstubAllGlobals();
});

it.each([[2, 8], [9, 1]])('keeps a selected Find hit through unrelated reply updates (%i to %i)', async (start, end) => {
  await show();
  const node = host.querySelector('p')!.firstChild!;
  expect(host.querySelector('.md-code-plain')).not.toBeNull();
  const selection = document.getSelection()!;
  selection.setBaseAndExtent(node, start, node, end);
  const selected = selection.toString();
  const find = createTranscriptScanner('typescript');
  const hits = () => find(host, host, 0, true);
  const before = hits().previews;
  expect(before).toHaveLength(1);
  await load();
  await show();
  expect(selection.anchorNode).toBe(node);
  expect(selection.anchorOffset).toBe(start);
  expect(selection.focusNode).toBe(node);
  expect(selection.focusOffset).toBe(end);
  expect(selection.toString()).toBe(selected);
  expect(hits().previews).toEqual(before);
  expect(host.querySelector('.md-code-plain')).not.toBeNull();
  await release();
  expect(host.querySelector('.md-code-shiki code.first')?.textContent).toBe('const n = 1;');
  expect(hits().previews).toEqual(before);
});

it('keeps the same focused control until blur but replaces changed links and content immediately', async () => {
  await show();
  const original = host.querySelector<HTMLButtonElement>('.md-reply-link')!;
  original.focus();
  await load();
  await show();
  expect(document.activeElement).toBe(original);
  expect(host.querySelector('.md-code-plain')).not.toBeNull();
  await show(source.replace('note.md', 'revision.md').replace('const n', 'const updated'));
  expect(original.isConnected).toBe(false);
  expect(host.querySelector('.md-code-shiki code')?.textContent).toBe('const updated = 1;');
  const next = host.querySelector<HTMLButtonElement>('.md-reply-link')!;
  expect(next.dataset.replyLink).toBe('revision.md');
  next.click();
  expect(open).toHaveBeenCalledOnce();
  expect(open.mock.calls[0]?.[1]).toBe(next);
});

it('coalesces theme repaint and retires the old deferred selection on replacement', async () => {
  await load();
  await show();
  const selection = document.getSelection()!;
  const node = host.querySelector('p')!.firstChild!;
  selection.setBaseAndExtent(node, 1, node, 6);
  grammar.paint = 'updated';
  act(() => { window.dispatchEvent(new Event(APPEARANCE_CHANGE_EVENT)); });
  await show();
  expect(selection.anchorNode).toBe(node);
  expect(host.querySelector('.md-code-shiki code.first')).not.toBeNull();
  await show(source.replace('typescript.', 'another language.'), 'two');
  const next = host.querySelector('.md-code-shiki code.updated');
  expect(next).not.toBeNull();
  expect(node.isConnected).toBe(false);
  expect(createTranscriptScanner('typescript')(host, host, 0, true).total).toBe(0);
  grammar.paint = 'discarded';
  await release();
  expect(host.querySelector('.md-code-shiki code')).toBe(next);
});
