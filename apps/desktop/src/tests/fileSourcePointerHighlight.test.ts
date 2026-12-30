// @vitest-environment jsdom
import { act, createElement, StrictMode } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { FileSource } from '../components/FileSource';
import { APPEARANCE_CHANGE_EVENT } from '../lib/preferences';
import { syntaxPointer } from '../lib/syntaxPointer';

const syntax = vi.hoisted(() => ({
  ready: false, color: 'red', pending: Promise.resolve(true), finish: () => {},
}));
vi.mock('../lib/highlight', async original => ({
  ...await original<typeof import('../lib/highlight')>(),
  isHighlighterReady: () => syntax.ready,
  ensureHighlighter: () => syntax.pending,
  highlightTokens: (text: string) => text.split('\n').map(content => [
    { content: content.slice(0, 5), color: 'gray' }, { content: content.slice(5), color: syntax.color },
  ]),
}));

const content = 'const review = (items: string[]) => items.join(", ");';
const file = {
  path: 'src/main.ts', name: 'main.ts', dir: 'src', extension: 'ts', language: 'TypeScript',
  size: content.length, mtime_ms: 1, binary: false, truncated: false, content,
};
const context = { onAdd: vi.fn(), matches: () => false, shortcut: '' };
const host = document.createElement('div');
let root: Root;
const show = (snapshot = file, suspended = false) => act(async () => {
  root.render(createElement(StrictMode, {}, createElement(FileSource, { file: snapshot, context, suspended })));
});
const load = () => act(async () => { syntax.finish(); await syntax.pending; });
const code = () => host.querySelector<HTMLElement>('.file-viewer-code')!;
const line = () => host.querySelector<HTMLElement>('.file-viewer-text')!;
const add = () => host.querySelector<HTMLButtonElement>('.file-context-bar button')!;
const token = () => line().querySelector<HTMLElement>('.diff-token:last-child');
function pointer(type: string) {
  const event = new MouseEvent(type, { bubbles: true, button: 0 });
  Object.defineProperties(event, { pointerId: { value: 4 }, isPrimary: { value: true } });
  act(() => { line().dispatchEvent(event); });
}

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  document.body.append(host);
  root = createRoot(host);
  syntax.ready = false;
  syntax.color = 'red';
  syntax.pending = new Promise(resolve => {
    syntax.finish = () => { syntax.ready = true; resolve(true); };
  });
  context.onAdd.mockClear();
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  document.getSelection()!.removeAllRanges();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it.each([false, true])('keeps the caret until release and restores exact offsets across tokens (reverse %s)', async reverse => {
  await show();
  code().focus();
  const node = line().firstChild!;
  const selection = document.getSelection()!;
  pointer('pointerdown');
  selection.collapse(node, reverse ? 12 : 6);
  await load();
  expect(line().firstChild).toBe(node);
  expect(add().disabled).toBe(true);
  selection.extend(node, reverse ? 6 : 12);
  act(() => { document.dispatchEvent(new Event('selectionchange')); });
  expect(line().firstChild).toBe(node);
  pointer('pointerup');
  expect(node.isConnected).toBe(false);
  expect(selection.toString()).toBe('review');
  expect(selection.anchorNode).toBe(token()!.firstChild);
  expect(selection.anchorOffset).toBe(reverse ? 7 : 1);
  expect(selection.focusOffset).toBe(reverse ? 1 : 7);
  expect(document.activeElement).toBe(code());
  expect(add().disabled).toBe(false);
  act(() => add().click());
  expect(context.onAdd).toHaveBeenCalledExactlyOnceWith({
    role: 'file', detail: 'src/main.ts:1', text: content, turnId: '', messageId: null,
  });
});

it('waits through palette and wrap updates then paints the latest revision on capture loss', async () => {
  await load();
  await show();
  pointer('pointerdown');
  const before = token();
  for (const color of ['green', 'blue']) {
    syntax.color = color;
    await act(async () => { window.dispatchEvent(new Event(APPEARANCE_CHANGE_EVENT)); });
  }
  await act(async () => {
    root.render(createElement(StrictMode, {}, createElement(FileSource, { file, context, wrapLines: true })));
  });
  expect(token()).toBe(before);
  expect(token()?.style.color).toBe('red');
  pointer('lostpointercapture');
  expect(token()?.style.color).toBe('blue');
  expect(line().textContent).toBe(content);
  expect(context.onAdd).not.toHaveBeenCalled();
});

it.each(['replaced', 'suspended', 'closed'])('drops a pending press when a source is %s', async mode => {
  await show();
  const owner = code();
  pointer('pointerdown');
  await load();
  expect(token()).toBeNull();
  if (mode === 'closed') act(() => root.render(null));
  else if (mode === 'suspended') await show(file, true);
  else await show({ ...file, path: 'other.ts', content: content.replace('review', 'newest') });
  expect(syntaxPointer(owner)).toBeUndefined();
  if (mode !== 'replaced') await show();
  expect(token()?.style.color).toBe('red');
  pointer('pointerup');
  expect(line().textContent).toBe(mode === 'replaced' ? content.replace('review', 'newest') : content);
  expect(add().disabled).toBe(true);
  expect(context.onAdd).not.toHaveBeenCalled();
});
