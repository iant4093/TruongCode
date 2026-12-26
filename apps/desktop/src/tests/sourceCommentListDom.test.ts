// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { SourceCommentList } from '../components/SourceCommentList';
import type { StoredSourceComment } from '../lib/sourceComments';

const note = {
  id: '1'.repeat(32), session: 'chat', workspace: '/work', path: 'app/雪 notes.ts',
  fingerprint: 'a'.repeat(64), first: 35, last: 37, body: 'Read <img src="remote">.',
};
const items = [note, { ...note, id: '2'.repeat(32), path: 'other.ts', body: 'Different body', first: 5, last: 5 }];
let container: HTMLDivElement;
let root: Root;
const show = vi.fn(async (_item: StoredSourceComment, _button: HTMLButtonElement) => {});
const toggle = () => container.querySelector<HTMLButtonElement>('.file-comments-toggle')!;
const filter = () => container.querySelector<HTMLInputElement>('input')!;
const rows = () => Array.from(container.querySelectorAll<HTMLButtonElement>('.file-comment-row'));
const render = (notes = items) => act(async () =>
  root.render(createElement(SourceCommentList, { items: notes, onShow: show })));
const press = async (key: string, init?: KeyboardEventInit) => {
  const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...init });
  await act(async () => { document.activeElement!.dispatchEvent(event); });
  return event;
};
const search = (text: string) => act(async () => {
  const field = filter();
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(field, text);
  field.dispatchEvent(new Event('input', { bubbles: true }));
});

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  show.mockClear();
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
});
afterEach(() => {
  act(() => root.unmount());
  container.remove();
  vi.unstubAllGlobals();
});

it('keeps collapsed comment text out of the DOM and filters by path, interior line, or literal body', async () => {
  await render();
  expect(toggle().getAttribute('aria-expanded')).toBe('false');
  expect(rows()).toHaveLength(0);
  expect(container.textContent).not.toContain(note.path);
  expect(container.textContent).not.toContain(note.body);
  await act(async () => toggle().click());
  expect(document.activeElement).toBe(filter());
  expect(container.querySelector('img')).toBeNull();
  for (const match of ['雪 NOTES', 'notes.ts:35', '#36', '37', 'img src=', 'REMOTE']) {
    await search(match);
    expect(rows()).toHaveLength(1);
    expect(rows()[0].textContent).toContain(note.body);
  }
  await search('unknown');
  expect(rows()).toHaveLength(0);
  expect(container.querySelector('[role="status"]')?.textContent).toBe('No matches');
  expect((await press('Escape', { isComposing: true })).defaultPrevented).toBe(false);
  expect(document.activeElement).toBe(filter());
  expect((await press('Escape')).defaultPrevented).toBe(true);
  expect(document.activeElement).toBe(toggle());
  await act(async () => toggle().click());
  expect(filter().value).toBe('');
  expect(show).not.toHaveBeenCalled();
});

it('keeps a single keyboard stop and returns to the filter without reading on navigation', async () => {
  await render();
  await act(async () => toggle().click());
  await press('ArrowDown', { shiftKey: true });
  expect(document.activeElement).toBe(filter());
  await press('ArrowDown');
  expect(document.activeElement).toBe(rows()[0]);
  await press('End');
  expect(rows().map(row => row.tabIndex)).toEqual([-1, 0]);
  expect(document.activeElement).toBe(rows()[1]);
  await press('Home');
  await press('ArrowUp');
  expect(document.activeElement).toBe(filter());
  await press('ArrowUp');
  expect(document.activeElement).toBe(rows()[1]);
  expect((await press('Enter', { repeat: true })).defaultPrevented).toBe(true);
  expect((await press(' ', { metaKey: true })).defaultPrevented).toBe(true);
  expect((await press('Enter', { isComposing: true })).defaultPrevented).toBe(true);
  expect(show).not.toHaveBeenCalled();
  await act(async () => rows()[1].click());
  expect(show).toHaveBeenCalledExactlyOnceWith(items[1], rows()[1]);
});

it('rejects a changed note between press and click, modified presses, and expired previews', async () => {
  const pointer = (event: string, shiftKey = false) => act(async () => {
    rows()[0].dispatchEvent(new MouseEvent(event, { bubbles: true, button: 0, detail: 1, shiftKey }));
  });
  await render();
  await act(async () => toggle().click());
  await pointer('pointerdown');
  const next = { ...note, first: 34, body: 'New content' };
  await render([next]);
  await pointer('click');
  await pointer('pointerdown');
  await pointer('pointercancel');
  await pointer('click');
  await pointer('pointerdown');
  await pointer('click', true);
  expect(show).not.toHaveBeenCalled();
  await pointer('pointerdown');
  await pointer('click');
  expect(show).toHaveBeenCalledExactlyOnceWith(next, rows()[0]);
  await render([{ ...note, fingerprint: 'live-' + note.id }]);
  expect(rows()[0].getAttribute('aria-disabled')).toBe('true');
  await act(async () => rows()[0].click());
  expect(show).toHaveBeenCalledOnce();
});
