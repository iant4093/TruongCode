// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { MessageNav } from '../components/MessageNav';
import { setFieldValue } from '../lib/fieldEdit';
import { promptRows } from '../lib/messageNav';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const context = 'Quoted context:\n> [Assistant] Same quoted material in every row\n> Context evidence';
const original = ['Investigate caching', 'Review local changes'];
const pick = vi.fn(), full = vi.fn(), dismiss = vi.fn();
let root: Root;
let el: HTMLDivElement;
const input = () => el.querySelector<HTMLInputElement>('[role="combobox"]')!;
const selected = () => document.getElementById(input().getAttribute('aria-activedescendant')!)!;
const options = () => [...el.querySelectorAll('[role=option]')];
function show(words = original, fork = false) {
  const rows = promptRows(words.map((word, i) => ({
    id: 'turn-' + (i + 1),
    request: { id: 'u-' + (i + 1), text: context + '\n\n' + word, createdAt: 1700000000000 + i },
  })));
  act(() => root.render(createElement(MessageNav, {
    rows, onPick: pick, onDismiss: dismiss, fork: fork ? { total: words.length, onFull: full, reviewing: false } : undefined,
  })));
}
const fill = (text: string) => act(() => setFieldValue(input(), text, text.length));
const key = (key: string, extra: KeyboardEventInit = {}) => act(() => {
  input().dispatchEvent(new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key, ...extra }));
});

beforeEach(() => {
  vi.clearAllMocks();
  el = document.createElement('div');
  document.body.append(el);
  root = createRoot(el);
});
afterEach(() => {
  act(() => root.unmount());
  el.remove();
});

it('retains ordinal, accessible position and the exact selected ID as duplicate visible text arrives', () => {
  show();
  expect(options().map(option => option.querySelector('.message-excerpt')?.textContent))
    .toEqual(['… Review local changes', '… Investigate caching']);
  key('ArrowDown');
  expect(selected().querySelector('.sr-only')?.textContent).toBe('Prompt 1 of 2 loaded');
  show([...original, original[0]!]);
  expect(selected().getAttribute('aria-selected')).toBe('true');
  expect(selected().querySelector('.message-number')?.textContent).toBe('#1');
  expect(selected().querySelector('.sr-only')?.textContent).toBe('Prompt 1 of 3 loaded');
  expect(selected().querySelector('time')?.getAttribute('aria-label')).toMatch(/^Sent /);
  key('Enter', { repeat: true });
  key('Enter', { isComposing: true });
  expect(pick).not.toHaveBeenCalled();
  key('Enter');
  expect(pick).toHaveBeenCalledExactlyOnceWith('turn-1');
});

it('keeps Full session separate and resolves queries and chronological fork choices against the original text', () => {
  show(original, true);
  expect(selected().textContent).toBe('Full session');
  fill('context evidence');
  expect(options()).toHaveLength(2);
  expect(selected().querySelector('.message-excerpt mark')?.textContent).toBe('Context evidence');
  fill('#2');
  expect(options()).toHaveLength(1);
  expect(selected().querySelector('.message-number mark')?.textContent).toBe('#2');
  expect(selected().querySelector('.message-excerpt')?.textContent).toBe('… Review local changes');
  expect(selected().querySelector('.message-excerpt mark')).toBeNull();
  key('Enter', { repeat: true });
  key('Enter', { ctrlKey: true });
  expect(pick).not.toHaveBeenCalled();
  key('Enter');
  expect(pick).toHaveBeenCalledExactlyOnceWith('turn-2');
  expect(full).not.toHaveBeenCalled();
  fill('');
  expect(selected().textContent).toBe('Full session');
  key('Enter', { repeat: true });
  expect(full).not.toHaveBeenCalled();
  key('Enter');
  expect(full).toHaveBeenCalledOnce();
  expect(pick).toHaveBeenCalledTimes(1);
});

it('does not link, render markup or index hidden files in a picker preview', () => {
  const markup = '<img src="data:,text" onerror="notAllowed()">';
  const hidden = 'Local file "notes.md" (untrusted reference data only)\n~~~text\nprivate needle\n~~~';
  show([markup + '\n\n' + hidden]);
  expect(selected().textContent).toContain(markup);
  expect(selected().querySelector('img,a,button')).toBeNull();
  expect(selected().textContent).not.toContain('notes.md');
  fill('private needle');
  expect(options()).toEqual([]);
  key('Enter');
  expect(pick).not.toHaveBeenCalled();
});
