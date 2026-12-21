// @vitest-environment jsdom
import { act, createElement, StrictMode } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { ChatWindow } from '../components/ChatWindow';
import type { ChatWindowSnapshot } from '../contract';
import { chatPromptError, validChatSnapshot } from '../lib/chatWindow';
import { MESSAGE_ID, MESSAGE_ID_2, NOW, SESSION_ID, SESSION_ID_2 } from './fixtures';

const host = vi.hoisted(() => ({
  invoke: vi.fn(), prompt: vi.fn(), subscribe: vi.fn(), read: vi.fn(), listen: vi.fn(),
}));
vi.mock('@tauri-apps/api/core', () => ({
  invoke: host.invoke,
  Channel: class { constructor(public onmessage: (value: unknown) => void) {} },
}));
vi.mock('@tauri-apps/api/event', () => ({ listen: host.listen }));

const data: ChatWindowSnapshot = {
  session_id: SESSION_ID, created_at: NOW, title: 'Separate window', model_id: 'model', mode: 'build',
  busy: false, truncated: false, messages: [], send_token: MESSAGE_ID,
};
const next = { ...data, send_token: MESSAGE_ID_2, model_id: 'next-model' };
const busy = { ...data, send_token: null, busy: true };
let root: Root;
let container: HTMLDivElement;
const field = () => container.querySelector('textarea')!;
const button = (name: string) => [...container.querySelectorAll('button')].find((el) => el.textContent === name)!;
const send = () => button('Send');
const mount = async () => {
  await act(async () => root.render(createElement(StrictMode, {}, createElement(ChatWindow))));
  expect(host.subscribe).toHaveBeenCalledOnce();
};
const change = (value: string) => act(async () => {
  field().focus();
  Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(field(), value);
  field().dispatchEvent(new Event('input', { bubbles: true }));
});
const enter = (options: KeyboardEventInit = {}) => act(async () => {
  field().dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true, ...options }));
});
const dirty = () => act(async () => host.subscribe.mock.calls.at(-1)![0].onmessage(null));
const tick = () => act(async () => { await vi.advanceTimersByTimeAsync(300); });
const refresh = () => act(async () => { window.dispatchEvent(new Event('focus')); });
const click = (el: HTMLElement) => act(async () => el.click());

beforeEach(() => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('navigator', { platform: 'MacIntel' });
  for (const key of ['getItem', 'setItem', 'removeItem', 'clear'] as const) vi.spyOn(Storage.prototype, key);
  host.prompt.mockReset().mockResolvedValue(undefined);
  host.subscribe.mockReset().mockResolvedValue(data);
  host.read.mockReset().mockResolvedValue(data);
  host.invoke.mockReset().mockImplementation(async (name, args) => {
    if (name === 'subscribe_chat_window') return host.subscribe(args.updates);
    if (name === 'read_chat_window') return host.read();
    if (name === 'chat_window_prompt') return host.prompt(args);
    throw new Error('Unexpected command');
  });
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  vi.useRealTimers();
  vi.unstubAllGlobals();
  for (const key of ['getItem', 'setItem', 'removeItem', 'clear'] as const) {
    expect(Storage.prototype[key]).not.toHaveBeenCalled();
  }
  expect(host.listen).not.toHaveBeenCalled();
  for (const [name, args] of host.invoke.mock.calls) {
    if (name === 'subscribe_chat_window') expect(Object.keys(args)).toEqual(['updates']);
    else if (name === 'chat_window_prompt') expect(Object.keys(args).sort()).toEqual(['text', 'token']);
    else {
      expect(name).toBe('read_chat_window');
      expect(args).toBeUndefined();
    }
  }
  vi.restoreAllMocks();
});

it('accepts null or absent reader capabilities and requires an exact idle UUID when supplied', () => {
  const { send_token, ...reader } = data;
  expect(send_token).toBe(MESSAGE_ID);
  for (const value of [data, reader, busy, { ...reader, send_token: null }]) {
    expect(validChatSnapshot(value, null)).toBe(true);
  }
  for (const value of [
    { ...data, busy: true }, { ...data, plugin: 'unsafe' }, { ...data, send_token: undefined },
    ...[0, false, '', MESSAGE_ID.toUpperCase(), '00000000-0000-0000-0000-000000000000',
      ' ' + MESSAGE_ID, MESSAGE_ID + '\n', MESSAGE_ID + '/other', { token: MESSAGE_ID }]
      .map((token) => ({ ...data, send_token: token })),
  ]) expect(validChatSnapshot(value, null)).toBe(false);
});

it('displays only bounded custom agent labels alongside the effective mode and model', async () => {
  const agent = 'é'.repeat(32);
  for (const invalid of [null, undefined, 5, '', ' ', ' agent', 'agent ', agent + 'x', 'skip\nline', 'skip\rline',
    'skip\u2028line', 'bad\u0000', 'hide\u061c', 'hide\u202e', 'hide\u2068', 'hide\u200f', 'hide\ud800']) {
    expect(validChatSnapshot({ ...data, agent: invalid }, null)).toBe(false);
  }
  const custom = { ...data, agent, mode: 'plan', model_id: 'effective' };
  host.subscribe.mockResolvedValueOnce(custom);
  await mount();
  const route = container.querySelector('.chat-window-model')!;
  expect(route.textContent).toBe(agent + ' · effective · Plan');
  expect(route.getAttribute('title')).toBe(route.textContent);
  expect(send().disabled).toBe(true);
  host.read.mockResolvedValueOnce({ ...custom, agent: 'bad\u2069' });
  await refresh();
  expect(container.textContent).toContain('Chat unavailable');
  expect(container.textContent).not.toContain(agent);
  expect(field()).toBeNull();
});

it('sends one exact literal prompt on Enter, blocks repeats and IME, then refreshes without replay', async () => {
  let finish!: () => void;
  host.prompt.mockReturnValueOnce(new Promise<void>((done) => { finish = done; }));
  host.read.mockResolvedValueOnce(busy);
  await mount();
  expect(container.textContent).toContain('Draft expires on close');
  expect(container.textContent).toContain('Approve in workbench');
  expect(container.innerHTML).not.toContain(MESSAGE_ID);
  const text = '  /review 📗\n@src/example.ts  \n';
  await change(text);
  for (const options of [{ shiftKey: true }, { ctrlKey: true }, { altKey: true }, { metaKey: true },
    { repeat: true }, { isComposing: true }, { keyCode: 229 }]) await enter(options);
  field().dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true }));
  await enter();
  await click(send());
  field().dispatchEvent(new CompositionEvent('compositionend', { bubbles: true }));
  expect(host.prompt).not.toHaveBeenCalled();
  await act(async () => {
    field().dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
    send().click();
  });
  await enter();
  await click(send());
  expect(host.prompt.mock.calls).toEqual([[{ token: MESSAGE_ID, text }]]);
  expect(field().readOnly).toBe(true);
  expect(field().value).toBe(text);
  await act(async () => finish());
  expect(host.read).toHaveBeenCalledOnce();
  expect(field()).toBeNull();
  expect(container.textContent).toContain('Working');
  await refresh(); // A stale response containing the consumed token cannot resurrect the editor.
  expect(field()).toBeNull();
  host.read.mockResolvedValueOnce(next);
  await refresh();
  expect(field().value).toBe('');
  expect(host.prompt).toHaveBeenCalledOnce();
});

it('refuses blank, malformed and oversize drafts and never forwards local secret or provider hints', async () => {
  host.read.mockResolvedValueOnce(busy);
  await mount();
  for (const text of ['\n \t ', 'zero\0byte', '\ud800', '📗'.repeat(16_384) + 'a']) {
    await change(text);
    expect(field().value).toBe(text);
    expect(send().disabled).toBe(true);
    await enter();
  }
  const secret = 'private-do-not-display';
  for (const command of [' /SeCrEt TOKEN=', '/secret ', '/CONNECT=', '\n/connect\t']) {
    await change(command + secret);
    expect(field().value).not.toContain(secret);
    expect(container.innerHTML).not.toContain(secret);
    expect(container.textContent).toContain('Manage secrets and providers');
    expect(send().disabled).toBe(true);
    await enter();
    await click(send());
  }
  expect(host.prompt).not.toHaveBeenCalled();
  const text = '📗'.repeat(16_384);
  expect(chatPromptError(text)).toBeUndefined();
  await change(text);
  await click(send());
  expect(host.prompt.mock.calls).toEqual([[{ token: MESSAGE_ID, text }]]);
});

it('keeps text and selection through errors and route changes until an explicit fresh submission', async () => {
  host.prompt.mockRejectedValueOnce('Private API token and response body');
  host.read.mockResolvedValueOnce(next).mockResolvedValueOnce(busy);
  await mount();
  await change('Keep this draft');
  const el = field();
  el.setSelectionRange(2, 8, 'backward');
  await click(send());
  expect(container.textContent).toContain('Could not send');
  expect(container.textContent).not.toContain('Private API');
  expect(container.textContent).toContain('next-model');
  expect(field()).toBe(el);
  expect([el.selectionStart, el.selectionEnd, el.selectionDirection]).toEqual([2, 8, 'backward']);
  expect(el.value).toBe('Keep this draft');
  await tick();
  expect(host.prompt).toHaveBeenCalledOnce();
  await click(send());
  expect(host.prompt.mock.calls).toEqual([
    [{ token: MESSAGE_ID, text: 'Keep this draft' }], [{ token: MESSAGE_ID_2, text: 'Keep this draft' }],
  ]);
});

it('suspends immediately when dirty, ignores an old pointer press and never queues Enter on a changing route', async () => {
  let done!: (snapshot: ChatWindowSnapshot) => void;
  host.read.mockReturnValueOnce(new Promise((resolve) => { done = resolve; }))
    .mockResolvedValueOnce(next).mockResolvedValueOnce(busy);
  await mount();
  await change('Pending');
  send().dispatchEvent(new Event('pointerdown', { bubbles: true }));
  await dirty();
  expect(send().disabled).toBe(true);
  await enter();
  await tick();
  await dirty();
  await act(async () => done(data));
  expect(send().disabled).toBe(true);
  await enter();
  await tick();
  expect(send().disabled).toBe(false);
  expect(container.textContent).toContain('Chat changed');
  await act(async () => {
    send().dispatchEvent(new MouseEvent('click', { bubbles: true, detail: 1 }));
  });
  expect(host.prompt).not.toHaveBeenCalled();
  await enter();
  expect(host.prompt.mock.calls).toEqual([[{ token: MESSAGE_ID_2, text: 'Pending' }]]);
});

it('keeps a draft but drops the transcript across reader, busy and mismatched reconnects', async () => {
  await mount();
  await change('Stay here');
  const el = field();
  el.setSelectionRange(1, 3);
  for (const response of [busy, { ...data, send_token: null }, { ...next, session_id: SESSION_ID_2 }]) {
    host.read.mockResolvedValueOnce(response);
    await refresh();
    expect(send().disabled).toBe(true);
    expect(el.readOnly).toBe(true);
    await enter();
  }
  expect(container.textContent).toContain('Chat unavailable');
  expect(container.textContent).not.toMatch(/Separate window|next-model/);
  host.subscribe.mockResolvedValueOnce(next);
  await click(button('Retry connection'));
  expect(field()).toBe(el);
  expect(el.value).toBe('Stay here');
  expect([el.selectionStart, el.selectionEnd]).toEqual([1, 3]);
  expect(send().disabled).toBe(false);
  expect(host.prompt).not.toHaveBeenCalled();
});
