// @vitest-environment jsdom
import { act, createElement, StrictMode } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import {
  ContextMenuHost, getContextMenuRequest, hideContextMenu, openGenericContextMenu,
} from '../components/ContextMenu';
import {
  bindFieldPaste, copyFieldSelection, cutFieldSelection, fieldLabel, pasteIntoField, readFieldSelection,
} from '../lib/fieldEdit';

const secret = 'synthetic-sensitive-field';
const write = vi.fn();
const read = vi.fn();
const exec = vi.fn();
const savedClipboard = Object.getOwnPropertyDescriptor(navigator, 'clipboard');
const savedExec = Object.getOwnPropertyDescriptor(document, 'execCommand');
let root: Root;
let field: HTMLInputElement;
const range = { start: 0, end: secret.length };
const item = (id: string) => document.querySelector<HTMLButtonElement>('[data-menu-item="' + id + '"]');

function open(keyboard = false) {
  field.focus();
  field.setSelectionRange(range.start, range.end);
  act(() => {
    field.dispatchEvent(keyboard
      ? new KeyboardEvent('keydown', { key: 'F10', shiftKey: true, bubbles: true, cancelable: true })
      : new MouseEvent('contextmenu', { bubbles: true, cancelable: true }));
  });
}

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  const holder = document.createElement('div');
  field = document.createElement('input');
  field.type = 'password';
  field.value = secret;
  document.body.append(holder, field);
  Object.defineProperty(navigator, 'clipboard', { configurable: true, value: {
    writeText: write.mockReset().mockResolvedValue(undefined), readText: read.mockReset().mockResolvedValue('pasted'),
  } });
  Object.defineProperty(document, 'execCommand', { configurable: true, value: exec.mockReset().mockReturnValue(false) });
  root = createRoot(holder);
  act(() => root.render(createElement(StrictMode, {}, createElement(ContextMenuHost))));
});

afterEach(() => {
  act(() => { hideContextMenu(); root.unmount(); });
  document.body.replaceChildren();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  if (savedClipboard) Object.defineProperty(navigator, 'clipboard', savedClipboard);
  else Reflect.deleteProperty(navigator, 'clipboard');
  if (savedExec) Object.defineProperty(document, 'execCommand', savedExec);
  else Reflect.deleteProperty(document, 'execCommand');
});

it.each(['pointer', 'keyboard'])('offers only Paste and Select all for a masked %s request', async (method) => {
  field.setAttribute('aria-label', secret);
  field.placeholder = secret;
  field.name = secret;
  open(method === 'keyboard');
  expect(getContextMenuRequest()?.sections.flatMap((section) => section.items.map((row) => row.id)))
    .toEqual(['paste', 'select-all']);
  expect(fieldLabel(field)).toBe('Protected field');
  expect(document.querySelector('[role=menu]')!.outerHTML).not.toContain(secret);
  expect(readFieldSelection(field)).toEqual({ ...range, value: '', text: '' });
  expect(document.activeElement).toBe(item('paste'));
  expect(read).not.toHaveBeenCalled();
  expect(write).not.toHaveBeenCalled();
  await act(async () => { item('select-all')!.click(); });
  expect(document.activeElement).toBe(field);
  expect([field.selectionStart, field.selectionEnd]).toEqual([0, secret.length]);
  open(method === 'keyboard');
  await act(async () => { item('paste')!.click(); });
  expect(read).toHaveBeenCalledOnce();
  expect(write).not.toHaveBeenCalled();
  expect(field.value).toBe('pasted');
  expect(document.activeElement).toBe(field);
});

it('refuses direct Cut or Copy without ever reading the hidden text or using a fallback', async () => {
  const getter = vi.spyOn(field, 'value', 'get');
  field.select();
  expect(readFieldSelection(field)).toEqual({ ...range, text: '', value: '' });
  expect(await copyFieldSelection(field, range)).toBe(false);
  expect(await cutFieldSelection(field, range)).toBe(false);
  expect(getter).not.toHaveBeenCalled();
  expect(write).not.toHaveBeenCalled();
  expect(exec).not.toHaveBeenCalled();
  expect(field.value).toBe(secret);
});

it.each(['copy', 'cut', 'paste'])('ignores a stale %s action after text becomes masked', async (id) => {
  field.type = 'text';
  open();
  const command = item(id)!;
  expect(command.disabled).toBe(false);
  field.type = 'password';
  await act(async () => { command.click(); });
  expect(field.value).toBe(secret);
  expect(write).not.toHaveBeenCalled();
  expect(read).not.toHaveBeenCalled();
  expect(exec).not.toHaveBeenCalled();
});

it.each(['replacement', 'reveal'])('rejects a right-click selection that crossed a %s', (kind) => {
  field.focus();
  field.select();
  act(() => {
    field.dispatchEvent(new MouseEvent('pointerdown', { button: 2, bubbles: true }));
    if (kind === 'replacement') {
      field.remove();
      field = document.createElement('input');
      document.body.append(field);
    }
    field.type = 'text';
    field.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true }));
  });
  expect(getContextMenuRequest()).toBeNull();
  expect(write).not.toHaveBeenCalled();
  open();
  expect(item('paste')).not.toBeNull();
});

it('does not reinstate clipboard actions when a masked field becomes visible mid-menu', async () => {
  open();
  field.type = 'text';
  expect(item('copy')).toBeNull();
  expect(item('cut')).toBeNull();
  await act(async () => { item('paste')!.click(); });
  expect(read).not.toHaveBeenCalled();
  expect(write).not.toHaveBeenCalled();
  open();
  await act(async () => { item('copy')!.click(); });
  expect(write).toHaveBeenCalledExactlyOnceWith(secret);
});

it('does not expose a masked selection through the generic menu', () => {
  field.focus();
  const selection = vi.spyOn(window, 'getSelection');
  act(() => { openGenericContextMenu({ x: 10, y: 12 }, document.body); });
  expect(item('generic-copy')!.disabled).toBe(true);
  expect(selection).not.toHaveBeenCalled();
});

it('discards a generic selection when its focused input becomes masked', async () => {
  field.type = 'text';
  field.focus();
  const selection = document.getSelection()!;
  vi.spyOn(selection, 'toString').mockReturnValue(secret);
  act(() => { openGenericContextMenu({ x: 10, y: 12 }, document.body); });
  expect(item('generic-copy')!.disabled).toBe(false);
  field.type = 'password';
  await act(async () => { item('generic-copy')!.click(); });
  expect(write).not.toHaveBeenCalled();
  expect(exec).not.toHaveBeenCalled();
});

it.each(['masked', 'edited', 'detached', 'readonly'])('does not delete a %s field after a delayed Cut', async (kind) => {
  field.type = 'text';
  let finish!: () => void;
  write.mockReturnValueOnce(new Promise<void>((resolve) => { finish = resolve; }));
  const result = cutFieldSelection(field, range);
  if (kind === 'masked') field.type = 'password';
  if (kind === 'edited') field.value = 'user edit';
  if (kind === 'detached') field.remove();
  if (kind === 'readonly') field.readOnly = true;
  finish();
  expect(await result).toBe(false);
  expect(field.value).toBe(kind === 'edited' ? 'user edit' : secret);
  expect(exec).not.toHaveBeenCalled();
});

it.each(['copy', 'cut'])('keeps the new editing target after a delayed %s rejection', async (action) => {
  field.type = 'text';
  let deny!: () => void;
  write.mockReturnValueOnce(new Promise<void>((_, reject) => { deny = () => reject(new Error('Denied')); }));
  open(true);
  await act(async () => { item(action)!.click(); });
  expect(write).toHaveBeenCalledExactlyOnceWith(secret);
  const other = document.createElement('textarea');
  other.value = 'Untouched';
  document.body.append(other);
  other.focus();
  other.setSelectionRange(1, 5);
  await act(async () => deny());
  expect(document.activeElement).toBe(other);
  expect([other.value, other.selectionStart, other.selectionEnd]).toEqual(['Untouched', 1, 5]);
  expect(exec).not.toHaveBeenCalled();
  expect(field.value).toBe(secret);
});

it.each(['edit', 'owner', 'selection'])('refuses a stale menu snapshot before Copy after a change in %s', async (reason) => {
  field.type = 'text';
  open();
  if (reason === 'edit') {
    field.value = 'x'.repeat(secret.length);
    field.select();
  }
  if (reason === 'owner') bindFieldPaste(field, { owner: {}, handle: () => false });
  if (reason === 'selection') field.setSelectionRange(1, 4);
  await act(async () => { item('copy')!.click(); });
  expect(write).not.toHaveBeenCalled();
  expect(exec).not.toHaveBeenCalled();
  expect(document.activeElement).not.toBe(field);
});

it.each(['owner', 'selection', 'edited', 'remasked', 'blurred', 'menu', 'pointer', 'composition', 'detached'])(
  'does not delete or steal focus on a delayed Cut success after %s', async (reason) => {
    field.type = 'text';
    let finish!: () => void;
    write.mockReturnValueOnce(new Promise<void>((resolve) => { finish = resolve; }));
    open();
    await act(async () => { item('cut')!.click(); });
    expect(write).toHaveBeenCalledExactlyOnceWith(secret);
    if (reason === 'owner') bindFieldPaste(field, { owner: {}, handle: () => false });
    if (reason === 'selection') field.setSelectionRange(0, 0);
    if (reason === 'edited') {
      field.value = 'typed';
      field.dispatchEvent(new Event('input', { bubbles: true }));
      field.value = secret;
      field.setSelectionRange(0, secret.length);
    }
    if (reason === 'remasked') {
      field.type = 'password';
      field.type = 'text';
      field.setSelectionRange(0, secret.length);
    }
    if (reason === 'blurred') window.dispatchEvent(new Event('blur'));
    if (reason === 'menu') act(() => { openGenericContextMenu({ x: 1, y: 2 }, document.body); });
    if (reason === 'pointer') document.body.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true }));
    if (reason === 'composition') field.dispatchEvent(new Event('compositionstart'));
    if (reason === 'detached') field.remove();
    const before = document.activeElement;
    await act(async () => finish());
    expect(field.value).toBe(secret);
    expect(document.activeElement).toBe(before);
    if (reason === 'menu') expect(getContextMenuRequest()?.testId).toBe('context-menu-page');
    expect(exec).not.toHaveBeenCalled();
  },
);

it('refuses native deletion when an editor redirects focus after a successful write', async () => {
  field.type = 'text';
  const other = document.createElement('input');
  other.value = 'Not selected';
  document.body.append(other);
  open();
  field.addEventListener('focus', () => other.focus(), { once: true });
  await act(async () => { item('cut')!.click(); });
  expect(write).toHaveBeenCalledExactlyOnceWith(secret);
  expect(exec).not.toHaveBeenCalled();
  expect(field.value).toBe(secret);
  expect(document.activeElement).toBe(other);
  expect(other.value).toBe('Not selected');
});

it.each(['copy', 'cut'])('preserves the immediate native fallback for %s', async (action) => {
  field.type = 'text';
  write.mockRejectedValueOnce(new Error('denied'));
  exec.mockImplementation((command: string) => command === 'copy');
  open(true);
  await act(async () => { item(action)!.click(); });
  expect(write).toHaveBeenCalledExactlyOnceWith(secret);
  expect(exec.mock.calls.map(([name]) => name)).toEqual(action === 'cut' ? ['copy', 'delete'] : ['copy']);
  expect(field.value).toBe(action === 'cut' ? '' : secret);
  expect(document.activeElement).toBe(field);
  expect(document.querySelector('body > textarea')).toBeNull();
});

it('does not fall back to a hidden textarea after the original text input becomes masked', async () => {
  field.type = 'text';
  let deny!: () => void;
  write.mockReturnValueOnce(new Promise<void>((_, reject) => { deny = () => reject(new Error('Denied')); }));
  const result = copyFieldSelection(field, range);
  field.type = 'password';
  deny();
  expect(await result).toBe(false);
  expect(exec).not.toHaveBeenCalled();
});

it.each(['text', 'password'])('retires a %s menu after intervening edits restored the same selection', async (type) => {
  field.type = type;
  open();
  field.value = 'temporary';
  field.dispatchEvent(new InputEvent('input', { bubbles: true }));
  field.value = secret;
  field.setSelectionRange(range.start, range.end);
  await act(async () => { item('paste')!.click(); });
  expect(read).not.toHaveBeenCalled();
  expect(field.value).toBe(secret);
  expect(exec).not.toHaveBeenCalled();
});

it.each(['caret', 'owner', 'type', 'edit-undo', 'new-menu', 'blur', 'composing', 'focus'])(
  'rejects Paste when the field or its user changes during a read (%s)', async (reason) => {
    field.type = 'text';
    let finish!: (text: string) => void;
    read.mockReturnValueOnce(new Promise<string>((resolve) => { finish = resolve; }));
    open(true);
    expect(read).not.toHaveBeenCalled();
    await act(async () => { item('paste')!.click(); });
    expect(read).toHaveBeenCalledOnce();
    if (reason === 'caret') field.setSelectionRange(1, 3);
    if (reason === 'owner') bindFieldPaste(field, { owner: {}, handle: () => false });
    if (reason === 'type') {
      field.type = 'password';
      field.type = 'text';
      field.select();
    }
    if (reason === 'edit-undo') {
      field.value = 'changed';
      field.dispatchEvent(new InputEvent('input', { bubbles: true }));
      field.value = secret;
      field.setSelectionRange(0, secret.length);
    }
    if (reason === 'new-menu') open();
    if (reason === 'blur') window.dispatchEvent(new Event('blur'));
    if (reason === 'composing') field.dispatchEvent(new Event('compositionstart'));
    if (reason === 'focus') {
      const other = document.createElement('input');
      document.body.append(other);
      other.focus();
      other.blur();
    }
    const focus = document.activeElement;
    await act(async () => finish('discard'));
    expect(read).toHaveBeenCalledOnce();
    expect(write).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(focus);
    expect(field.value).toBe(secret);
    expect(exec).not.toHaveBeenCalled();
    if (reason === 'new-menu') expect(item('paste')).not.toBeNull();
  },
);

it.each(['insert', 'native'])('never issues a %s paste after the editor redirects focus', async (kind) => {
  field.type = 'text';
  const other = document.createElement('textarea');
  other.value = 'other';
  document.body.append(other);
  if (kind === 'native') read.mockRejectedValueOnce(new Error('denied'));
  open();
  field.addEventListener('focus', () => other.focus(), { once: true });
  await act(async () => { item('paste')!.click(); });
  expect(read).toHaveBeenCalledOnce();
  expect(document.activeElement).toBe(other);
  expect(field.value).toBe(secret);
  expect(other.value).toBe('other');
  expect(exec).not.toHaveBeenCalled();
});

it.each(['text', 'password', 'email'])('pastes at a valid %s caret without inspecting a selection', async (type) => {
  field.type = type;
  field.focus();
  if (type !== 'email') field.setSelectionRange(1, 1);
  act(() => { field.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true })); });
  expect(read).not.toHaveBeenCalled();
  await act(async () => { item('paste')!.click(); });
  expect(read).toHaveBeenCalledOnce();
  expect(write).not.toHaveBeenCalled();
  expect(field.value).toBe(type === 'email' ? secret + 'pasted' : secret.slice(0, 1) + 'pasted' + secret.slice(1));
});

it.each(['masked', 'revealed', 'detached', 'edited', 'disabled', 'inert'])(
  'rejects delayed Paste into a %s or replaced private control', async (kind) => {
    if (kind === 'masked') field.type = 'text';
    let finish!: (text: string) => void;
    read.mockReturnValueOnce(new Promise<string>((resolve) => { finish = resolve; }));
    const result = pasteIntoField(field, range);
    if (kind === 'masked') field.type = 'password';
    if (kind === 'revealed') field.type = 'text';
    if (kind === 'detached') field.remove();
    if (kind === 'edited') field.value = 'later';
    if (kind === 'disabled') field.disabled = true;
    if (kind === 'inert') field.setAttribute('inert', '');
    finish('unwanted paste');
    expect(await result).toBe('failed');
    expect(field.value).toBe(kind === 'edited' ? 'later' : secret);
    expect(exec).not.toHaveBeenCalled();
  },
);
