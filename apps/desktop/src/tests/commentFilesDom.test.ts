// @vitest-environment jsdom
import { act, createElement, useRef, useState } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { CommentField } from '../components/CommentField';
import type { CommentProject } from '../lib/commentFiles';
import { useFileViewerKeys } from '../lib/fileViewerKeys';
import type { WorkspaceFileMatch } from '../contract';

const bridge = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => bridge);

let root: Root;
let host: HTMLDivElement;
let valid: boolean;
let project: CommentProject;
const cancel = vi.fn();
const saved = vi.fn();
const requests: Array<(rows: WorkspaceFileMatch[]) => void> = [];
const search = 'search_workspace_files', stop = 'cancel_workspace_file_search';
const args = (cmd: string) => bridge.invoke.mock.calls.filter(([name]) => name === cmd).map(([, params]) => params);
const editor = () => host.querySelector<HTMLTextAreaElement>('textarea')!;
const list = () => document.querySelector<HTMLDivElement>('.comment-files');
const options = () => Array.from(document.querySelectorAll<HTMLElement>('.comment-files [role=option]'));
const advance = (ms = 160) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });

function Form({ initial, scope, name }: { initial: string; scope: CommentProject; name: string }) {
  const [body, setBody] = useState(initial);
  const panel = useRef<HTMLDivElement>(null);
  useFileViewerKeys({ panel, onClose: cancel });
  return createElement('div', { ref: panel, 'data-source-editor': '', 'aria-modal': true },
    createElement(CommentField, {
      value: body, limit: 1200, 'aria-label': 'Test comment', commentKey: name, project: scope,
      onChange: e => setBody(e.currentTarget.value),
      onKeyDown: e => { if (e.key === 'Enter' && !e.shiftKey && !e.nativeEvent.isComposing) saved(); },
    }),
    createElement('button', { 'data-source-cancel': '', onClick: cancel }, 'Cancel'));
}

function render(initial = '', scope = project, name = 'comment') {
  return act(async () => root.render(createElement(Form, { initial, scope, name })));
}

async function key(key: string, init: KeyboardEventInit = {}) {
  const event = new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key, ...init });
  await act(async () => { editor().dispatchEvent(event); });
  return event.defaultPrevented;
}

async function write(data: string, inputType = 'insertText') {
  const field = editor();
  const text = field.value.slice(0, field.selectionStart) + data + field.value.slice(field.selectionEnd);
  const end = field.selectionStart + data.length;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(field, text);
    field.setSelectionRange(end, end);
    field.dispatchEvent(new InputEvent('input', { inputType, data, bubbles: true }));
  });
}
async function type(text: string) {
  editor().focus();
  for (const char of text) {
    await key(char);
    await write(char);
  }
}
async function finish(i: number, ...paths: string[]) {
  await act(async () => requests[i](paths.map(path => {
    const name = path.slice(path.lastIndexOf('/') + 1);
    return { name, path, dir: path.slice(0, Math.max(0, path.lastIndexOf('/'))) };
  })));
}

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  vi.spyOn(HTMLTextAreaElement.prototype, 'getBoundingClientRect')
    .mockReturnValue(new DOMRect(40, 520, 280, 60));
  valid = true;
  project = { workspace: '/work/one', owner: {}, current: () => valid };
  cancel.mockReset();
  saved.mockReset();
  requests.length = 0;
  bridge.invoke.mockReset().mockImplementation(async (cmd: string) => {
    if (cmd === search) return new Promise<WorkspaceFileMatch[]>(done => requests.push(done));
    if (cmd !== stop) throw new Error('Unexpected command');
  });
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  expect(bridge.invoke.mock.calls.map(([name]) => name).filter(name => name !== search && name !== stop)).toEqual([]);
  expect(list()).toBeNull();
});

it('only searches a freshly authored token, navigates literal unicode rows, and never submits a comment', async () => {
  await render('note:  rest');
  editor().focus();
  editor().setSelectionRange(6, 6);
  await type('@');
  await advance(200);
  expect(args(search)).toEqual([]);
  await type('src');
  await advance(159);
  expect(args(search)).toEqual([]);
  expect(await key('Enter')).toBe(true);
  await advance(1);
  expect(args(search)).toEqual([{ expectedWorkspace: project.workspace, query: 'src', limit: 50,
    request: { consumer: expect.any(String), sequence: 1 } }]);
  await finish(0, 'src/one.rs', '../private', 'src/树 café.rs');
  expect(options().map(row => row.textContent)).toEqual(['src/one.rs', 'src/树 café.rs']);
  expect(editor().getAttribute('aria-controls')).toBe(list()?.id);
  expect(await key('ArrowUp')).toBe(true);
  expect(editor().getAttribute('aria-activedescendant')).toBe(options()[1]!.id);
  expect(await key('ArrowDown')).toBe(true);
  expect(await key('ArrowDown')).toBe(true);
  expect(await key('Tab')).toBe(true);
  expect(editor().value).toBe('note: @src/树 café.rs  rest');
  expect(editor().selectionStart).toBe('note: @src/树 café.rs '.length);
  expect(editor().selectionEnd).toBe(editor().selectionStart);
  expect(document.activeElement).toBe(editor());
  expect(list()).toBeNull();
  expect(saved).not.toHaveBeenCalled();
  expect(cancel).not.toHaveBeenCalled();
});

it('dismisses results before the source dialog consumes Escape and keeps modified editing keys', async () => {
  await render();
  await type('@src');
  await advance();
  await finish(0, 'src/new.rs');
  expect(await key('ArrowDown', { altKey: true })).toBe(false);
  expect(await key('Enter', { shiftKey: true })).toBe(false);
  expect(await key('Enter', { isComposing: true })).toBe(false);
  expect(await key('Enter', { repeat: true })).toBe(true);
  expect(await key('Escape')).toBe(true);
  expect(cancel).not.toHaveBeenCalled();
  expect(saved).not.toHaveBeenCalled();
  expect(list()).toBeNull();
  expect(editor().value).toBe('@src');
  expect(await key('Escape')).toBe(true);
  expect(cancel).toHaveBeenCalledTimes(1);
});

it.each(['Enter', 'Tab'])('blocks %s on a scrolled path and skips rows under the key hints', async action => {
  await render();
  await type('See @src');
  await advance();
  const names = Array.from({ length: 6 }, (_, i) => 'src/file-' + i + '.ts');
  await finish(0, ...names);
  const popup = list()!;
  const rows = options();
  vi.spyOn(popup, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 100, 300, 120));
  vi.spyOn(popup.querySelector('.comment-files-help')!, 'getBoundingClientRect')
    .mockReturnValue(new DOMRect(0, 190, 300, 30));
  rows.forEach((row, i) => vi.spyOn(row, 'getBoundingClientRect').mockImplementation(
    () => new DOMRect(0, 100 + i * 30 - popup.scrollTop, 300, 30)));
  const point = { bubbles: true, clientX: 32, clientY: 122 };
  await act(async () => {
    popup.dispatchEvent(new WheelEvent('wheel', { ...point, deltaY: 60 }));
    popup.scrollTop = 60;
    // The keyboard event can arrive before the scroll event.
    if (action === 'Tab') popup.dispatchEvent(new Event('scroll'));
  });
  expect(await key(action)).toBe(true);
  await act(async () => { rows[2].dispatchEvent(new MouseEvent('mousemove', point)); });
  expect(editor().hasAttribute('aria-activedescendant')).toBe(false);
  expect(editor().value).toBe('See @src');
  expect(await key('Enter', { repeat: true })).toBe(true);
  expect(await key('ArrowDown', { isComposing: true })).toBe(false);
  expect(await key(action === 'Enter' ? 'ArrowUp' : 'ArrowDown')).toBe(true);
  const target = action === 'Enter' ? 4 : 2;
  expect(editor().getAttribute('aria-activedescendant')).toBe(rows[target].id);
  expect(await key(action)).toBe(true);
  expect(editor().value).toBe('See @' + names[target] + ' ');
  expect(document.activeElement).toBe(editor());
  expect(args(search)).toHaveLength(1);
  expect(saved).not.toHaveBeenCalled();
});

it('rejects a press spanning a scroll and leaves a new click on the visible path available', async () => {
  await render();
  await type('@src');
  await advance();
  await finish(0, 'src/a.ts', 'src/b.ts');
  const row = options()[1];
  const press = () => row.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true, button: 0 }));
  const click = () => row.dispatchEvent(new MouseEvent('click', { bubbles: true, button: 0, detail: 1 }));
  await act(async () => {
    press();
    list()!.scrollTop = 8;
    click();
  });
  expect(editor().value).toBe('@src');
  await act(async () => { press(); click(); });
  expect(editor().value).toBe('@src/b.ts ');
  expect(saved).not.toHaveBeenCalled();
});

it('requires a matching click on the same result and refuses changed, moved or stale rows', async () => {
  await render();
  await type('@src');
  await advance();
  await finish(0, 'src/one.rs', 'src/two.rs');
  const [old, second] = options();
  const press = (el: HTMLElement) => el.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true, button: 0 }));
  const click = (el: HTMLElement) => el.dispatchEvent(new MouseEvent('click', { bubbles: true, button: 0, detail: 1 }));
  await act(async () => { press(old!); click(second!); });
  expect(editor().value).toBe('@src');
  await act(async () => { press(old!); });
  await type('/t');
  await act(async () => { click(old!); });
  expect(editor().value).toBe('@src/t');
  await advance();
  await finish(1, 'src/two.rs');
  await act(async () => { press(options()[0]!); click(options()[0]!); });
  expect(editor().value).toBe('@src/two.rs ');
  expect(document.activeElement).toBe(editor());
  expect(saved).not.toHaveBeenCalled();
});

it.each(['blur', 'context', 'hidden', 'inert', 'owner', 'name', 'caret', 'portal'] as const)(
  'rechecks live ownership and visibility immediately before dispatch after %s', async reason => {
    await render();
    await type('@src');
    let modal: HTMLElement | undefined;
    try {
      await act(async () => {
        if (reason === 'blur') editor().blur();
        if (reason === 'context') valid = false;
        if (reason === 'hidden') vi.spyOn(document, 'hidden', 'get').mockReturnValue(true);
        if (reason === 'inert') host.setAttribute('inert', '');
        if (reason === 'caret') editor().setSelectionRange(1, 1);
        if (reason === 'portal') {
          modal = document.createElement('section');
          modal.setAttribute('aria-modal', 'true');
          document.body.append(modal);
        }
      });
      if (reason === 'name') await render('', project, 'next');
      if (reason === 'owner') await render('', { ...project, owner: {} });
      await advance();
      expect(args(search)).toEqual([]);
      expect(list()).toBeNull();
    } finally { modal?.remove(); }
  });

it('cancels replaced requests and never revives late results even after matching owner or query returns', async () => {
  await render();
  await type('@src');
  await advance();
  await type('/foo');
  expect(args(stop)).toEqual([{ request: args(search)[0].request }]);
  await advance();
  await finish(0, 'src/private.rs');
  expect(options()).toHaveLength(0);
  await render('', { ...project, owner: {} });
  await render();
  await finish(1, 'src/food.rs');
  expect(list()).toBeNull();
  expect(args(stop)).toHaveLength(2);
  expect(editor().value).toBe('@src/foo');
});

it('drops obsolete visible choices and does not turn their Enter into a save', async () => {
  await render();
  await type('@src');
  await advance();
  await finish(0, 'src/one.rs');
  const old = options()[0]!;
  valid = false;
  expect(await key('Enter')).toBe(true);
  expect(list()).toBeNull();
  await act(async () => { old.click(); });
  expect(editor().value).toBe('@src');
  expect(saved).not.toHaveBeenCalled();
  expect(cancel).not.toHaveBeenCalled();
});

it('keeps normal save shortcuts with the host and only claims a plain Enter while results are current', async () => {
  await render();
  await type('@src');
  await advance();
  await finish(0, 'src/one.rs');
  expect(await key('Enter', { ctrlKey: true })).toBe(false);
  expect(saved).toHaveBeenCalledTimes(1);
  expect(editor().value).toBe('@src');
  expect(await key('Enter')).toBe(true);
  expect(editor().value).toBe('@src/one.rs ');
  expect(saved).toHaveBeenCalledTimes(1);
  await advance(500);
  expect(args(search)).toHaveLength(1);
});

it('never promotes a pasted, dropped or programmatically replaced @ to a keyboard gesture', async () => {
  await render();
  editor().focus();
  for (const source of ['paste', 'drop']) {
    await key('@');
    await act(async () => { editor().dispatchEvent(new Event(source, { bubbles: true })); });
    await write('@');
    await type('folder');
    await advance(220);
    await type(' ');
  }
  await write('@');
  await type('source');
  await advance(220);
  expect(args(search)).toEqual([]);
});

it('does not search on paste, restored content, native replacement, private inputs or an IME composition', async () => {
  await render('@restored');
  await type('x ');
  await write('@copied', 'insertFromPaste');
  await type('x ');
  await write('@');
  await type('x ');
  await type('@.env ');
  await type('@sk-test');
  await advance(200);
  await type(' ');
  await act(async () => { editor().dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true })); });
  await type('@漢');
  await act(async () => { editor().dispatchEvent(new CompositionEvent('compositionend', { bubbles: true })); });
  await advance(200);
  expect(args(search)).toEqual([]);
  expect(list()).toBeNull();
});
