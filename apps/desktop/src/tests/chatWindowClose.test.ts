// @vitest-environment jsdom
import { act, createElement, StrictMode } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { ChatWindow } from '../components/ChatWindow';
import type { ChatWindowSnapshot } from '../contract';
import { MESSAGE_ID, MESSAGE_ID_2, NOW, SESSION_ID, SESSION_ID_2 } from './fixtures';

const host = vi.hoisted(() => ({
  invoke: vi.fn(), control: vi.fn(), subscribe: vi.fn(), read: vi.fn(), send: vi.fn(),
}));
vi.mock('@tauri-apps/api/core', () => ({
  invoke: host.invoke,
  Channel: class { constructor(public onmessage: (notice: unknown) => void) {} },
}));

const data: ChatWindowSnapshot = {
  session_id: SESSION_ID, created_at: NOW, title: 'Child', model_id: 'local', mode: 'build',
  truncated: false, busy: false, messages: [], send_token: MESSAGE_ID,
};
let root: Root;
let parent: HTMLElement;
const field = () => parent.querySelector('textarea')!;
const dialog = () => document.querySelector<HTMLDialogElement>('dialog[role="alertdialog"]');
const button = (label: string) => [...document.querySelectorAll('button')].find(item => item.textContent === label)!;
const notice = (value: unknown, index = -1) => act(async () => {
  host.subscribe.mock.calls.at(index)![0].onmessage(value);
});
const key = (key: string, options: KeyboardEventInit = {}) => act(async () => {
  document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...options }));
});
const edit = (value: string) => act(async () => {
  const input = field();
  input.focus();
  Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(input, value);
  input.dispatchEvent(new Event('input', { bubbles: true }));
  input.setSelectionRange(2, 7, 'backward');
});
const challenge = MESSAGE_ID_2;
const choices = () => host.control.mock.calls.map(([action]) => action.choice ?? action);

beforeEach(async () => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('navigator', { platform: 'MacIntel' });
  host.subscribe.mockReset().mockResolvedValue(data);
  host.read.mockReset().mockResolvedValue(data);
  host.control.mockReset().mockResolvedValue(true);
  host.send.mockReset();
  host.invoke.mockReset().mockImplementation((name, args) => {
    if (name === 'subscribe_chat_window') return host.subscribe(args.updates);
    if (name === 'read_chat_window') return host.read();
    if (name === 'chat_window_control') return host.control(args.control);
    if (name === 'chat_window_prompt') return host.send(args);
    throw new Error('Unexpected command');
  });
  vi.spyOn(Storage.prototype, 'setItem');
  vi.spyOn(Storage.prototype, 'getItem');
  parent = document.createElement('div');
  document.body.append(parent);
  root = createRoot(parent);
  await act(async () => root.render(createElement(StrictMode, {}, createElement(ChatWindow))));
  expect(host.subscribe).toHaveBeenCalledOnce();
});

afterEach(() => {
  act(() => root.unmount());
  parent.remove();
  expect(dialog()).toBeNull();
  expect(Storage.prototype.setItem).not.toHaveBeenCalled();
  expect(Storage.prototype.getItem).not.toHaveBeenCalled();
  expect(host.invoke.mock.calls.every(([cmd]) => ['read_chat_window', 'subscribe_chat_window',
    'chat_window_control', 'chat_window_prompt'].includes(cmd))).toBe(true);
  for (const [control] of host.control.mock.calls) {
    if (typeof control === 'object') {
      expect(Object.keys(control).sort()).toEqual(['choice', 'request']);
      expect([challenge, SESSION_ID_2]).toContain(control.request);
      expect(['review', 'keep', 'discard']).toContain(control.choice);
    }
  }
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it('answers the exact initial challenge once for a clean window and locks input until destruction', async () => {
  await notice(challenge);
  await notice(challenge);
  expect(host.control.mock.calls).toEqual([[{ request: challenge, choice: 'discard' }]]);
  expect(field().readOnly).toBe(true);
  expect(dialog()).toBeNull();
});

it('keeps the reviewed close choice and backward selection at the local scale', async () => {
  await edit('draft to keep');
  await key('-', { metaKey: true, code: 'Minus' });
  await notice(challenge);
  expect(dialog()).toBe(document.querySelector('body > .chat-window-close'));
  expect(document.activeElement).toBe(button('Keep editing'));
  await key('=', { metaKey: true, code: 'Equal' });
  expect(document.body.style.getPropertyValue('--chat-window-panel-zoom')).toBe('0.9');
  await key('Escape');
  expect(choices()).toEqual(['review', 'keep']);
  expect(document.activeElement).toBe(field());
  expect([field().value, field().selectionStart, field().selectionEnd, field().selectionDirection])
    .toEqual(['draft to keep', 2, 7, 'backward']);
  expect(host.send).not.toHaveBeenCalled();
});

it('keeps the native close challenge live during hidden updates and restores the reviewed draft', async () => {
  await edit('draft to keep');
  const hidden = vi.spyOn(document, 'hidden', 'get').mockReturnValue(true);
  await act(async () => { document.dispatchEvent(new Event('visibilitychange')); });
  await notice(null);
  await notice(challenge);
  expect(choices()).toEqual(['review']);
  expect(host.read).not.toHaveBeenCalled();
  hidden.mockReturnValue(false);
  await act(async () => { document.dispatchEvent(new Event('visibilitychange')); });
  expect(host.read).toHaveBeenCalledOnce();
  expect(document.activeElement).toBe(button('Keep editing'));
  await key('Escape');
  expect(choices()).toEqual(['review', 'keep']);
  expect([field().value, field().selectionStart, field().selectionEnd, field().selectionDirection])
    .toEqual(['draft to keep', 2, 7, 'backward']);
  expect(host.send).not.toHaveBeenCalled();
});

it('keeps a private draft and selection on Escape including after repeated requests and a refresh', async () => {
  await edit('unsent local text');
  await key('w', { metaKey: true });
  await key('w', { metaKey: true, repeat: true });
  await notice(challenge);
  await notice(challenge);
  expect(document.querySelectorAll('dialog')).toHaveLength(1);
  expect(document.activeElement).toBe(button('Keep editing'));
  expect(dialog()?.textContent).not.toContain('unsent local text');
  await key('Tab');
  expect(document.activeElement).toBe(button('Discard draft and close'));
  await key('f', { metaKey: true });
  await key('Escape', { repeat: true });
  await key('Escape', { isComposing: true });
  expect(dialog()).not.toBeNull();
  expect(parent.querySelector('.find-input')).toBeNull();
  await act(async () => { window.dispatchEvent(new Event('focus')); });
  await key('Escape');
  expect(choices()).toEqual(['close', 'review', 'review', 'keep']);
  expect(dialog()).toBeNull();
  const input = field();
  expect(document.activeElement).toBe(input);
  expect([input.value, input.selectionStart, input.selectionEnd, input.selectionDirection])
    .toEqual(['unsent local text', 2, 7, 'backward']);
  expect(host.send).not.toHaveBeenCalled();
});

it('requires an acknowledged review even for spaces and does not replay a double discard', async () => {
  await edit('   ');
  let resolve!: (ok: boolean) => void;
  host.control.mockImplementationOnce(() => new Promise<boolean>(done => { resolve = done; }));
  await notice(challenge);
  const discard = button('Discard draft and close');
  expect(discard.disabled).toBe(true);
  await act(async () => discard.click());
  expect(choices()).toEqual(['review']);
  await act(async () => resolve(true));
  expect(discard.disabled).toBe(false);
  await act(async () => { discard.click(); discard.click(); button('Keep editing').click(); });
  expect(choices()).toEqual(['review', 'discard']);
  expect(field().value).toBe('   ');
  expect(host.send).not.toHaveBeenCalled();
});

it('retains the draft after a rejected close and ignores old channel signals after retry', async () => {
  await edit('recover exactly');
  await notice(challenge);
  host.control.mockRejectedValueOnce(new Error('private IPC content'));
  await act(async () => button('Discard draft and close').click());
  expect(parent.textContent).not.toContain('private IPC content');
  expect(host.subscribe).toHaveBeenCalledTimes(2);
  expect(dialog()).toBeNull();
  expect(field().value).toBe('recover exactly');
  expect(field().readOnly).toBe(false);
  host.read.mockResolvedValueOnce({ ...data, session_id: SESSION_ID_2 });
  await act(async () => { window.dispatchEvent(new Event('focus')); });
  expect(parent.textContent).toContain('Chat unavailable');
  await notice(SESSION_ID_2);
  expect(dialog()).not.toBeNull();
  await key('Escape');
  const old = host.subscribe.mock.calls.length - 1;
  await act(async () => button('Retry connection').click());
  await notice(SESSION_ID_2, old);
  expect(dialog()).toBeNull();
  expect(field().value).toBe('recover exactly');
  expect(host.send).not.toHaveBeenCalled();
});

it('rejects a mismatched DOM draft at confirmation and never auto-closes during composition', async () => {
  await edit('preserved');
  await act(async () => { field().dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true })); });
  await notice(challenge);
  expect(choices()).toEqual(['keep']);
  await act(async () => { field().dispatchEvent(new CompositionEvent('compositionend', { bubbles: true })); });
  await notice(SESSION_ID_2);
  await act(async () => {
    field().value = 'racing edit';
    button('Discard draft and close').click();
  });
  expect(choices()).toEqual(['keep', 'review', 'keep']);
  expect(dialog()).toBeNull();
  expect(host.send).not.toHaveBeenCalled();
});

it('does not discard a sending prompt and leaves a failed send reviewable', async () => {
  let fail!: () => void;
  host.send.mockReturnValueOnce(new Promise((_, reject) => { fail = () => reject(new Error()); }));
  await edit('one live send');
  await key('Enter');
  await notice(challenge);
  expect(choices()).toEqual(['keep']);
  expect(dialog()).toBeNull();
  await act(async () => fail());
  await notice(SESSION_ID_2);
  expect(document.activeElement).toBe(button('Keep editing'));
  await key('Escape');
  expect(field().value).toBe('one live send');
  expect(host.send).toHaveBeenCalledOnce();
});

it.each(['', '文字'])('releases only a removed field’s composition after busy (pre-edit %s)', async preedit => {
  const original = field();
  original.focus();
  await act(async () => { original.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true })); });
  if (preedit) await edit(preedit);
  const refresh = async (snapshot: ChatWindowSnapshot) => {
    host.read.mockResolvedValueOnce(snapshot);
    await act(async () => { window.dispatchEvent(new Event('focus')); });
  };
  await refresh({ ...data, send_token: null, busy: true });
  expect(field()).toBe(preedit ? original : null);
  await refresh({ ...data, send_token: MESSAGE_ID_2 });
  if (preedit) {
    expect(field()).toBe(original);
    expect(field().value).toBe(preedit);
    await key('Enter');
    await key('w', { metaKey: true });
    expect(host.send).not.toHaveBeenCalled();
    expect(choices()).toEqual([]);
    await act(async () => { original.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true })); });
  } else {
    expect(field()).not.toBe(original);
    await edit('First edit');
  }
  await key('w', { metaKey: true });
  expect(choices()).toEqual(['close']);
  await key('Enter');
  expect(host.send.mock.calls).toEqual([[{ token: MESSAGE_ID_2, text: preedit || 'First edit' }]]);
});

it('does not lose a composition commit while the automatic Keep reply is in flight', async () => {
  await edit('before');
  let resolve!: (ok: boolean) => void;
  host.control.mockImplementationOnce(() => new Promise<boolean>(done => { resolve = done; }));
  await act(async () => { field().dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true })); });
  await notice(challenge);
  expect(choices()).toEqual(['keep']);
  await edit('before文字');
  await act(async () => { field().dispatchEvent(new CompositionEvent('compositionend', { bubbles: true })); });
  await act(async () => resolve(true));
  expect(field().value).toBe('before文字');
  expect(host.send).not.toHaveBeenCalled();
});

it('invalidates an open review on a late input even when its acknowledgment is still pending', async () => {
  await edit('before');
  let resolve!: (ok: boolean) => void;
  host.control.mockImplementationOnce(() => new Promise<boolean>(done => { resolve = done; }));
  await notice(challenge);
  const discard = button('Discard draft and close');
  expect(discard.disabled).toBe(true);
  await edit('before文字');
  expect(dialog()).toBeNull();
  await act(async () => resolve(true));
  await act(async () => discard.click());
  expect(choices()).toEqual(['review', 'keep']);
  expect(field().value).toBe('before文字');
  expect(host.send).not.toHaveBeenCalled();
});
