// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { QueuedFollowUps, type QueuedFollowUpsProps } from '../components/QueuedFollowUps';
import { enqueuePrompt } from '../lib/followups';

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

it('keeps a file comment and count beside the question, with all original context still editable', () => {
  const comment = { role: 'file-comment' as const, detail: 'src/main.ts:2-9', id: 'f', turnId: '',
    messageId: null, text: 'local code '.repeat(800) + '\nComment: Please fix this.' };
  const second = { ...comment, id: 'b', role: 'browser' as const, text: 'Browser note', detail: 'site' };
  const result = enqueuePrompt({}, 'session', 'Where should I begin?', { quotes: [comment, second] });
  if (!result.ok) throw new Error('Expected a queued prompt.');
  render({ items: [result.item] });
  click('toggle');
  const row = host.querySelector<HTMLElement>('.followup-queue-text')!;
  expect(row.dataset.queueText).toBe('Where should I begin?');
  expect(row.textContent).toContain('File comment · src/main.ts:2-9');
  expect(row.textContent).toContain('+1 more');
  expect(row.textContent).not.toContain('local code');
  expect(row.title).toBe(result.item.text);
  click('edit');
  expect(editor().value).toBe(result.item.text);
  expect(editor().value).toBe('Quoted context:\n> [File comment · src/main.ts:2-9] ' +
    comment.text.replace('\n', '\n> ') + '\n\n> [Browser · site] Browser note\n\nWhere should I begin?');
});

it('does not project hidden prompt bodies or rescan other rows on parent and editor changes', () => {
  let reads = 0;
  const body = 'entry  '.repeat(7000);
  const extra = { id: 'long', createdAt: 3, get text() { reads++; return body; } };
  render({ items: [...props.items, extra] });
  expect(list().hidden).toBe(true);
  expect(list().childElementCount).toBe(0);
  expect(reads).toBe(0);
  expect(host.querySelector('.followup-queue-count')?.textContent).toBe('Queued (3)');
  click('toggle');
  const long = host.querySelector<HTMLElement>('[data-queue-item="long"] [data-queue-text]')!;
  expect(long.title).toBe(body);
  expect(long.dataset.queueText?.length).toBeLessThanOrEqual(180);
  expect(reads).toBeGreaterThan(0);
  const first = reads;
  render({ busy: false });
  render();
  click('edit');
  key('Escape', { isComposing: true });
  expect(document.activeElement).toBe(editor());
  key('Escape');
  expect(reads).toBe(first);
  click('toggle');
  expect(list().hidden).toBe(true);
  expect(list().childElementCount).toBe(0);
});

it('abandons a replaced row even if the same bucket-local ID is immediately reused', () => {
  short = false;
  render({ busy: false });
  click('edit');
  const old = editor();
  render({ items: [{ ...props.items[0], text: 'Different prompt' }] });
  expect(old.isConnected).toBe(false);
  expect(editor()).toBeNull();
  expect(list().textContent).toContain('Different prompt');
  expect(list().textContent).not.toContain('Review');
  expect(props.onEdit).not.toHaveBeenCalled();
  expect(props.onSendNext).not.toHaveBeenCalled();
});

it('keeps an active editor during a refresh and only saves after controls unlock', () => {
  short = false;
  render();
  click('edit');
  const active = editor();
  render({ locked: true });
  expect(button('edit-save').disabled).toBe(true);
  key('Enter');
  expect(props.onEdit).not.toHaveBeenCalled();
  expect(editor()).toBe(active);
  render({ locked: false });
  key('Enter');
  expect(props.onEdit).toHaveBeenCalledExactlyOnceWith('first', 'Review');
});
