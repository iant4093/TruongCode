// @vitest-environment jsdom
import { act, createElement, createRef, useState } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { FileTreeFilter } from '../components/FileTreeFilter';
import { ShortcutsFilter } from '../components/ShortcutsFilter';
import type { ShortcutFilter } from '../lib/keymapSearch';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let host: HTMLElement;
let root: Root;
const files = createRef<HTMLInputElement>();
const keys = createRef<HTMLInputElement>();
const open = vi.fn();
const get = (selector: string) => host.querySelector<HTMLElement>(selector)!;

function Filters({ disabled = false }) {
  const [value, change] = useState('');
  const [query, filter] = useState<ShortcutFilter>({ text: '' });
  return createElement('section', null,
    createElement(FileTreeFilter, {
      inputRef: files, open: true, value, onChange: change, activePath: null, watchTick: 0, refreshTick: 0,
      onRefresh: vi.fn(), onOpenFile: open, onMenu: vi.fn(),
    }),
    createElement(ShortcutsFilter, {
      field: keys, isMac: false, disabled, query, count: 0, onFilter: filter,
    }));
}

function press(selector: string, options: MouseEventInit = {}) {
  const event = new MouseEvent('mousedown', { cancelable: true, bubbles: true, ...options });
  act(() => { get(selector).dispatchEvent(event); });
  return event.defaultPrevented;
}

beforeEach(() => {
  host = document.createElement('div');
  document.body.appendChild(host);
  root = createRoot(host);
  act(() => root.render(createElement(Filters)));
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.clearAllMocks();
});

it('focuses only the adjacent filter on padding and icon presses without touching the selection or IME', () => {
  const input = files.current!;
  act(() => keys.current!.focus());
  expect(press('.files-filter')).toBe(true);
  expect(document.activeElement).toBe(input);
  const blur = vi.fn();
  input.addEventListener('blur', blur);
  act(() => {
    input.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true }));
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, '入力中');
    input.dispatchEvent(new Event('input', { bubbles: true }));
    input.setSelectionRange(1, 2);
  });
  expect(press('.files-filter .search-field-icon circle')).toBe(true);
  expect(press('.files-filter input')).toBe(false);
  expect(blur).not.toHaveBeenCalled();
  expect([input.value, input.selectionStart, input.selectionEnd]).toEqual(['入力中', 1, 2]);
  const escaped = new KeyboardEvent('keydown', { key: 'Escape', bubbles: true });
  act(() => { input.dispatchEvent(escaped); });
  expect(input.value).toBe('入力中');
  act(() => {
    input.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true }));
    get('.files-filter .search-field-clear').click();
  });
  expect(input.value).toBe('');
  expect(document.activeElement).toBe(input);
  expect(open).not.toHaveBeenCalled();
  expect(press('.shortcut-filter-box .search-field-icon')).toBe(true);
  expect(document.activeElement).toBe(keys.current);
});

it('leaves shortcut capture and its buttons independent of frame activation', () => {
  act(() => files.current!.focus());
  expect(press('.shortcut-filter-capture svg')).toBe(false);
  expect(document.activeElement).toBe(files.current);
  act(() => get('.shortcut-filter-capture').click());
  const input = keys.current!;
  expect(input.readOnly).toBe(true);
  expect(press('.shortcut-filter-box')).toBe(true);
  expect(document.activeElement).toBe(input);
  expect(input.readOnly).toBe(true);
  act(() => { input.dispatchEvent(new KeyboardEvent('keydown', {
    key: 'p', ctrlKey: true, cancelable: true, bubbles: true,
  })); });
  expect(input.value).toBe('Ctrl+P');
  act(() => files.current!.focus());
  expect(press('.shortcut-filter-box .search-field-clear svg')).toBe(false);
  expect(document.activeElement).toBe(files.current);
  act(() => get('.shortcut-filter-box .search-field-clear').click());
  expect(document.activeElement).toBe(input);
  expect(input.value).toBe('');
});

it('ignores secondary, modified, disabled and hidden presses', () => {
  act(() => files.current!.focus());
  for (const options of [{ button: 1 }, { button: 2 }, { ctrlKey: true }, { shiftKey: true },
    { altKey: true }, { metaKey: true }]) {
    expect(press('.shortcut-filter-box', options)).toBe(false);
  }
  for (const name of ['inert', 'hidden', 'aria-hidden']) {
    const wrapper = get('.shortcut-filter');
    wrapper.setAttribute(name, 'true');
    expect(press('.shortcut-filter-box')).toBe(false);
    wrapper.removeAttribute(name);
  }
  act(() => root.render(createElement(Filters, { disabled: true })));
  expect(press('.shortcut-filter-box .search-field-icon')).toBe(false);
  expect(document.activeElement).toBe(files.current);
});
