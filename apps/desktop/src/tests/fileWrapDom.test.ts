// @vitest-environment jsdom
import { act, createElement, Fragment, useState } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { FileViewer } from '../components/FileViewer';
import { TimelinePanel } from '../components/SettingsPages';
import { loadPreferences, savePreferences, type UiPreferences } from '../lib/preferences';
import { paletteSettings } from '../lib/settingsSearch';
import type { WorkspaceFileContent } from '../contract';

vi.mock('../contract', async (importOriginal) => ({
  ...await importOriginal<typeof import('../contract')>(),
  workspaceFileStat: async () => ({ mtime_ms: 1, size: 100 }),
}));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const long = '    ' + 'a'.repeat(220) + 'needle';
const source: WorkspaceFileContent = {
  path: 'example.txt', name: 'example.txt', dir: '', extension: 'txt', language: null,
  size: 100, mtime_ms: 1, content: long + '\r\n\t  second\r\nlast', binary: false, truncated: false,
};
const add = vi.fn();
const context = { onAdd: add, matches: () => false, shortcut: '' };
const original = ['getBoundingClientRect', 'getClientRects'].map((name) =>
  [name, Object.getOwnPropertyDescriptor(Range.prototype, name)] as const);
let container: HTMLDivElement;
let root: Root;

function Harness({ file = source, passive = false }: { file?: WorkspaceFileContent; passive?: boolean }) {
  const [preferences, setPreferences] = useState(() => loadPreferences());
  function update(patch: Partial<UiPreferences>) {
    const next = { ...preferences, ...patch };
    setPreferences(next);
    savePreferences(next);
  }
  return createElement(Fragment, null,
    createElement(TimelinePanel, { preferences, onChangePreferences: update }),
    createElement(FileViewer, {
      file, path: file.path, loading: false, error: null, editors: [], revealLabel: 'Reveal',
      onClose: vi.fn(), onRetry: vi.fn(), onRefresh: async () => null, onOpenInEditor: vi.fn(),
      onReveal: vi.fn(), onOpenFile: vi.fn(), fileContext: passive ? undefined : context,
      wrapLines: preferences.wrapFileLines,
      onWrapLinesChange: (wrapFileLines: boolean) => update({ wrapFileLines }),
    }),
  );
}

beforeEach(() => {
  localStorage.clear();
  add.mockClear();
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});
afterEach(() => {
  act(() => root.unmount());
  container.remove();
  for (const [name, descriptor] of original) {
    if (descriptor) Object.defineProperty(Range.prototype, name, descriptor);
    else Reflect.deleteProperty(Range.prototype, name);
  }
  localStorage.clear();
});

const get = (selector: string) => container.querySelector<HTMLElement>(selector)!;
const click = (selector: string) => act(() => get(selector).click());
const toggle = '.file-wrap-toggle';
const setting = '[role="switch"][aria-label="Wrap file lines"]';

it('uses one preference for the viewer, search results and Settings, including passive sources and reloads', () => {
  expect(paletteSettings('source wrapping')[0]?.label).toBe('Wrap file lines');
  act(() => root.render(createElement(Harness)));
  expect(get(toggle).getAttribute('aria-pressed')).toBe('false');
  click(setting);
  expect(get(toggle).getAttribute('aria-pressed')).toBe('true');
  expect(get('.file-viewer-code.is-wrapped')).toBeTruthy();
  expect(loadPreferences().wrapCodeBlocks).toBe(false);
  act(() => root.render(createElement(Harness, { key: 'reload', passive: true })));
  expect(get('.file-context-bar')).toBeNull();
  expect(get(toggle).getAttribute('aria-pressed')).toBe('true');
  click(toggle);
  expect(get(setting).getAttribute('aria-checked')).toBe('false');
  expect(loadPreferences().wrapFileLines).toBe(false);
});

it('preserves logical gutters, whitespace, selection and quote provenance through soft wrapping', () => {
  act(() => root.render(createElement(Harness)));
  const first = get('.file-viewer-text');
  click('[aria-label="Select line 1"]');
  act(() => { get('[aria-label="Select line 2"]').dispatchEvent(
    new MouseEvent('click', { bubbles: true, shiftKey: true })); });
  click(toggle);
  expect(get('.file-viewer-text') === first).toBe(true);
  expect(first.textContent).toBe(long);
  expect(container.querySelectorAll('.file-viewer-line')).toHaveLength(3);
  expect(container.querySelectorAll('.file-viewer-line[data-selected]')).toHaveLength(2);
  expect(get('.file-context-bar [role=status]').textContent).toBe('Lines 1–2');
  click('.file-context-bar button');
  expect(add).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
    detail: 'example.txt:1-2', text: long + '\n\t  second',
  }));
});

it('keeps a visible logical row and the original horizontal offset across zoomed wrap and unwrap', () => {
  const file = { ...source, content: Array.from({ length: 90 }, (_, i) => i + ': ' + long).join('\n') };
  act(() => root.render(createElement(Harness, { file })));
  const view = get('.file-viewer-code-wrap');
  const code = get('.file-viewer-code');
  Object.defineProperty(view, 'currentCSSZoom', { value: 1.2 });
  view.getBoundingClientRect = () => new DOMRect(10, 80, 600, 300);
  const rows = Array.from(code.querySelectorAll<HTMLElement>('[data-line]'));
  rows.forEach((row, i) => {
    row.getBoundingClientRect = () => {
      const height = code.classList.contains('is-wrapped') ? 100 : 20;
      return new DOMRect(10, 80 + (height * i - view.scrollTop) * 1.2, 600, height * 1.2);
    };
  });
  view.scrollTop = 69 * 20 + 3;
  view.scrollLeft = 82;
  const previous = rows[69].getBoundingClientRect().top;
  click(toggle);
  expect(view.scrollTop).toBeCloseTo(69 * 100 + 3);
  expect(rows[69].getBoundingClientRect().top).toBeCloseTo(previous);
  view.scrollLeft = 0;
  click(toggle);
  expect(rows[69].getBoundingClientRect().top).toBeCloseTo(previous);
  expect(view.scrollLeft).toBe(82);
  click('[aria-label="Select line 74"]');
  const selected = rows[73].getBoundingClientRect().top;
  click(toggle);
  expect(rows[73].getBoundingClientRect().top).toBeCloseTo(selected);
  expect(get('[data-line="74"]').getAttribute('data-selected')).toBe('true');
});

it('highlights a match across soft wraps without coloring unrelated columns or double-tinting syntax spans', () => {
  Object.defineProperties(Range.prototype, {
    getBoundingClientRect: { configurable: true, value: () => new DOMRect(60, 20, 300, 36) },
    getClientRects: { configurable: true, value: () => [
      new DOMRect(340, 20, 20, 16), new DOMRect(340, 20, 20, 16),
      new DOMRect(60, 40, 10, 16), new DOMRect(70, 40, 18, 16),
    ] },
  });
  act(() => root.render(createElement(Harness)));
  click('.file-find-toggle');
  const input = get('.file-find-bar input');
  act(() => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, 'needle');
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
  expect(container.querySelectorAll('.is-current[data-file-match]')).toHaveLength(1);
  click(toggle);
  const fragments = Array.from(container.querySelectorAll<HTMLElement>('.is-current[data-file-match]'));
  expect(fragments.map((el) => [el.style.left, el.style.top, el.style.width])).toEqual([
    ['340px', '20px', '20px'], ['60px', '40px', '28px'],
  ]);
  expect(get('.file-find-bar [role=status]').textContent).toBe('1 of 1');
  click(toggle);
  expect(container.querySelectorAll('.is-current[data-file-match]')).toHaveLength(1);
});

it('offers wrapping only in text source mode and preserves the preference while previewing Markdown', () => {
  const file = { ...source, name: 'notes.md', path: 'notes.md', extension: 'md' };
  act(() => root.render(createElement(Harness, { file })));
  expect(get(toggle)).toBeNull();
  click('[data-file-view-mode="source"]');
  click(toggle);
  click('[data-file-view-mode="preview"]');
  expect(get(toggle)).toBeNull();
  click('[data-file-view-mode="source"]');
  expect(get(toggle).getAttribute('aria-pressed')).toBe('true');
});
