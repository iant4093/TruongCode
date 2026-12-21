// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { QueuedFollowUps, type QueuedFollowUpsProps } from '../components/QueuedFollowUps';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root;
let host: HTMLDivElement;
let short: boolean;
let props: QueuedFollowUpsProps;
const watches = new Set<() => void>();
const button = (suffix: string) => host.querySelector<HTMLButtonElement>('.followup-queue-' + suffix)!;
const editor = () => host.querySelector<HTMLTextAreaElement>('.followup-queue-edit-input')!;
const list = () => host.querySelector('ol')!;
const click = (suffix: string) => act(() => { button(suffix).click(); });
const resize = (compact: boolean) => act(() => {
  short = compact;
  for (const notify of watches) notify();
});
const key = (key: string, init: KeyboardEventInit = {}) => act(() => {
  document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...init }));
});

function render(changes: Partial<QueuedFollowUpsProps> = {}) {
  props = { ...props, ...changes };
  act(() => root.render(createElement(QueuedFollowUps, props)));
}

beforeEach(() => {
  short = true;
  vi.stubGlobal('matchMedia', () => ({
    get matches() { return short; },
    addEventListener: (_type: string, notify: () => void) => { watches.add(notify); },
    removeEventListener: (_type: string, notify: () => void) => { watches.delete(notify); },
  }));
  host = document.createElement('div');
  document.body.appendChild(host);
  root = createRoot(host);
  props = {
    items: [{ id: 'first', text: 'Review', createdAt: 1 }, { id: 'second', text: 'Verify', createdAt: 2 }],
    busy: true, cancelling: false, locked: false, onClear: vi.fn(), onSendNext: vi.fn(),
    onMove: vi.fn(), onRemove: vi.fn(), onEdit: vi.fn(() => null),
  };
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.unstubAllGlobals();
  expect(watches.size).toBe(0);
});

it('discloses a short queue and handles successive Escape presses before a running turn can be stopped', () => {
  render();
  const outside = vi.fn();
  window.addEventListener('keydown', outside);
  try {
    expect(list().hidden).toBe(true);
    expect(button('toggle').getAttribute('aria-controls')).toBe(list().id);
    expect(button('toggle').getAttribute('aria-expanded')).toBe('false');
    click('toggle');
    expect(list().hidden).toBe(false);
    act(() => { document.body.dispatchEvent(new Event('pointerdown', { bubbles: true })); });
    expect(list().hidden).toBe(true);
    click('toggle');
    click('edit');
    expect(document.activeElement).toBe(editor());
    expect(button('toggle').disabled).toBe(true);
    expect(button('clear').disabled).toBe(true);
    key('Escape');
    expect(document.activeElement).toBe(button('edit'));
    key('Escape');
    expect(outside).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(button('toggle'));
    expect(list().hidden).toBe(true);
    expect(props.onEdit).not.toHaveBeenCalled();
    expect(props.onSendNext).not.toHaveBeenCalled();
    expect(props.onClear).not.toHaveBeenCalled();
  } finally {
    window.removeEventListener('keydown', outside);
  }
});

it('preserves the edited item and its selection across resize, then returns focus to the same row', () => {
  short = false;
  render({ busy: false });
  expect(button('toggle')).toBeNull();
  expect(list().hidden).toBe(false);
  act(() => { host.querySelector<HTMLButtonElement>('[data-queue-edit="second"]')!.click(); });
  const field = editor();
  field.setSelectionRange(1, 4);
  resize(true);
  expect(button('toggle').getAttribute('aria-expanded')).toBe('true');
  expect(button('send-next').disabled).toBe(true);
  expect(editor()).toBe(field);
  expect(document.activeElement).toBe(field);
  expect([field.selectionStart, field.selectionEnd]).toEqual([1, 4]);
  key('Enter', { isComposing: true });
  expect(props.onEdit).not.toHaveBeenCalled();
  key('Enter');
  expect(props.onEdit).toHaveBeenCalledExactlyOnceWith('second', 'Verify');
  expect(document.activeElement?.getAttribute('data-queue-edit')).toBe('second');
  expect(button('send-next').disabled).toBe(false);
  expect(props.onSendNext).not.toHaveBeenCalled();
  resize(false);
  expect(button('toggle')).toBeNull();
  expect(list().hidden).toBe(false);
});

it('keeps a rejected edit open, cancels from its buttons, and drops an auto-drained editor', () => {
  render({ onEdit: vi.fn(() => 'Prompt is no longer valid') });
  click('toggle');
  click('edit');
  key('Enter');
  expect(host.querySelector('[role="alert"]')?.textContent).toContain('no longer valid');
  button('edit-save').focus();
  key('Escape');
  expect(document.activeElement).toBe(button('edit'));
  click('edit');
  render({ items: props.items.slice(1), busy: false, locked: true });
  expect(editor()).toBeNull();
  expect(button('clear').disabled).toBe(true);
  expect(button('send-next').disabled).toBe(true);
  expect(props.onEdit).toHaveBeenCalledTimes(1);
  expect(props.onSendNext).not.toHaveBeenCalled();
});
