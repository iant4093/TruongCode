// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeAll, beforeEach, expect, it, vi } from 'vitest';
import { FileSource } from '../components/FileSource';
import type { WorkspaceFileContent } from '../contract';
import { ensureHighlighter } from '../lib/highlight';
import { selectedPoint } from '../lib/fileDefinition';

// Hold the transition to real Shiki output until the native selection exists.
const syntax = vi.hoisted(() => ({ ready: false, tick: 0 }));
vi.mock('../components/CodeTokens', async original => ({
  ...await original<typeof import('../components/CodeTokens')>(),
  useCodeHighlight: () => ({ highlightReady: syntax.ready, appearanceTick: syntax.tick }),
}));

const lines = ['fn main() {', '    let name = "🦊漢字";', '', '    println!("{}", name);', '}'];
const content = lines.join('\r\n');
const file: WorkspaceFileContent = {
  path: 'src/main.rs', name: 'main.rs', dir: 'src', extension: 'rs', language: 'Rust',
  size: new TextEncoder().encode(content).length, mtime_ms: 1, binary: false, truncated: false, content,
};
const add = vi.fn();
const context = { onAdd: add, shortcut: 'Ctrl+Shift+L', matches: () => false };
let root: Root;
let host: HTMLDivElement;
const code = (line: number) => host.querySelector<HTMLElement>('[data-line="' + line + '"] code')!;
const field = () => host.querySelector<HTMLElement>('.file-viewer-code')!;
const selection = () => document.getSelection()!;
const draw = (current = file, suspended = false) =>
  act(() => root.render(createElement(FileSource, { file: current, context, suspended })));
function paint(current = file, suspended = false) {
  syntax.ready = true;
  syntax.tick++;
  draw(current, suspended);
  expect(host.querySelector('.diff-token')).not.toBeNull();
}

beforeAll(async () => { expect(await ensureHighlighter()).toBe(true); });
beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  syntax.ready = false;
  add.mockClear();
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  draw();
  expect(host.querySelector('.diff-token')).toBeNull();
  field().focus();
});
afterEach(() => {
  selection().removeAllRanges();
  act(() => root.unmount());
  host.remove();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

function select(anchor: Node, start: number, extent: Node, end: number) {
  act(() => {
    selection().setBaseAndExtent(anchor, start, extent, end);
    document.dispatchEvent(new Event('selectionchange'));
  });
}

function backwards() {
  const range = selection().getRangeAt(0);
  return range.endContainer === selection().anchorNode && range.endOffset === selection().anchorOffset;
}

it.each([false, true])('keeps a precise UTF-16 source point, raw text and direction across tokens (reversed %s)', reverse => {
  const text = code(2).firstChild!;
  const start = lines[1].indexOf('name');
  const end = lines[1].indexOf('字') + 1;
  select(text, reverse ? end : start, text, reverse ? start : end);
  const expected = lines[1].slice(start, end);
  paint();
  expect(text.isConnected).toBe(false);
  expect(selection().toString()).toBe(expected);
  expect(backwards()).toBe(reverse);
  expect(selectedPoint(host, lines)).toBe('2:' + (start + 1));
  expect(document.activeElement).toBe(field());
  expect(add).not.toHaveBeenCalled();
  // Loading another theme can replace spans with plain text again.
  syntax.ready = false;
  draw();
  expect(selection().toString()).toBe(expected);
  expect(backwards()).toBe(reverse);
  expect(selectedPoint(host, lines)).toBe('2:' + (start + 1));
});

it('keeps a backwards cross-line selection across a blank row without widening the quoted source', () => {
  select(code(4).firstChild!, 12, code(2).firstChild!, 7);
  const raw = selection().toString();
  paint();
  expect(selection().toString()).toBe(raw);
  expect(backwards()).toBe(true);
  expect(selectedPoint(host, lines)).toBe('');
  expect(host.querySelectorAll('[data-selected]')).toHaveLength(3);
  act(() => host.querySelector<HTMLButtonElement>('.file-context-bar button')!.click());
  expect(add).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
    text: lines.slice(1, 4).join('\n'), detail: 'src/main.rs:2-4',
  }));
});

it.each(['snapshot', 'changed', 'blur', 'hidden', 'inactive', 'suspended', 'dialog', 'collapsed', 'outside', 'cleared'])(
  'never reconstructs a retired or foreign selection after %s', reason => {
    const text = code(2).firstChild!;
    select(text, 4, text, 12);
    const external = document.createElement('button');
    external.textContent = 'Different file';
    host.append(external);
    if (reason === 'blur') vi.spyOn(document, 'hasFocus').mockReturnValue(false);
    if (reason === 'hidden') vi.spyOn(document, 'hidden', 'get').mockReturnValue(true);
    if (reason === 'inactive') host.setAttribute('inert', '');
    if (reason === 'dialog') external.focus();
    if (reason === 'collapsed') selection().collapse(text, 8);
    if (reason === 'outside') select(text, 4, external.firstChild!, 3);
    if (reason === 'cleared') selection().removeAllRanges();
    const focus = document.activeElement;
    const restore = vi.spyOn(selection(), 'setBaseAndExtent');
    const current = reason === 'snapshot' ? { ...file } :
      reason === 'changed' ? { ...file, content: content.replace('name', 'user') } : file;
    paint(current, reason === 'suspended');
    expect(restore).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(focus);
    expect(add).not.toHaveBeenCalled();
    if (reason === 'inactive' || reason === 'suspended') {
      host.removeAttribute('inert');
      draw();
      expect(restore).not.toHaveBeenCalled();
    }
  },
);
