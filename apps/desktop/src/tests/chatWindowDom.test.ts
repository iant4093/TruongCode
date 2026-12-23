// @vitest-environment jsdom
import { act, createElement, StrictMode } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { ChatWindow } from '../components/ChatWindow';
import type { ChatWindowSnapshot } from '../contract';
import { MESSAGE_ID, MESSAGE_ID_2, NOW, SESSION_ID, SESSION_ID_2 } from './fixtures';

const host = vi.hoisted(() => ({
  invoke: vi.fn(), listen: vi.fn(), nativeWindow: vi.fn(), read: vi.fn(), subscribe: vi.fn(), control: vi.fn(),
}));
vi.mock('@tauri-apps/api/core', () => ({
  invoke: host.invoke,
  Channel: class { constructor(public onmessage: (v: unknown) => void) {} },
}));
vi.mock('@tauri-apps/api/window', () => ({ getCurrentWindow: host.nativeWindow }));
vi.mock('@tauri-apps/api/event', () => ({ listen: host.listen }));

const data: ChatWindowSnapshot = {
  session_id: SESSION_ID, created_at: NOW, title: 'Reader title', model_id: 'test-model', mode: 'build',
  busy: false, truncated: true, messages: [
    { id: MESSAGE_ID, role: 'user', text: 'Review **this** and https://invalid.test/?a=1', clipped: false },
    { id: MESSAGE_ID_2, role: 'assistant', text: '<img onerror=alert(1)> Review. REVIEW.', clipped: true },
  ],
};
let root: Root;
let container: HTMLDivElement;
let scroll: typeof Element.prototype.scrollIntoView;
const one = (selector: string) => container.querySelector<HTMLElement>(selector)!;
const label = (name: string) => '[aria-label="' + name + '"]';
const click = (selector: string) => act(async () => one(selector).click());
const button = (text: string) => [...container.querySelectorAll('button')].find((b) => b.textContent === text)!;
const key = (key: string, options: KeyboardEventInit = {}) => act(async () => {
  (document.activeElement ?? window).dispatchEvent(new KeyboardEvent('keydown', {
    key, bubbles: true, cancelable: true, ...options,
  }));
});
const tick = (ms: number) => act(async () => vi.advanceTimersByTimeAsync(ms).then(() => {}));
const notice = (value: unknown = null, index = -1) =>
  act(async () => host.subscribe.mock.calls.at(index)![0].onmessage(value));
const focus = () => act(async () => { window.dispatchEvent(new Event('focus')); });
const mount = async () => {
  await act(async () => root.render(createElement(StrictMode, {}, createElement(ChatWindow))));
  expect(host.subscribe).toHaveBeenCalledOnce();
};
const retry = () => act(async () => button('Retry connection').click());

beforeEach(() => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('navigator', { platform: 'MacIntel' });
  scroll = Element.prototype.scrollIntoView;
  Element.prototype.scrollIntoView = vi.fn();
  vi.spyOn(Storage.prototype, 'setItem');
  vi.spyOn(Storage.prototype, 'getItem');
  vi.spyOn(Storage.prototype, 'removeItem');
  host.subscribe.mockReset().mockResolvedValue(data);
  host.read.mockReset().mockResolvedValue(data);
  host.control.mockReset().mockImplementation(async (name: string) => name === 'toggleMaximize');
  host.invoke.mockReset().mockImplementation(async (name, args) => {
    switch (name) {
      case 'subscribe_chat_window': return host.subscribe(args.updates);
      case 'read_chat_window': return host.read();
      case 'chat_window_control': return host.control(args.control);
      default: throw new Error('Unexpected command');
    }
  });
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  document.documentElement.classList.remove('is-maximized');
  Element.prototype.scrollIntoView = scroll;
  vi.useRealTimers();
  vi.unstubAllGlobals();
  expect(Storage.prototype.getItem).not.toHaveBeenCalled();
  expect(Storage.prototype.setItem).not.toHaveBeenCalled();
  expect(Storage.prototype.removeItem).not.toHaveBeenCalled();
  vi.restoreAllMocks();
  expect(host.listen).not.toHaveBeenCalled();
  expect(host.nativeWindow).not.toHaveBeenCalled();
  for (const [command, args] of host.invoke.mock.calls) {
    if (command === 'subscribe_chat_window') expect(Object.keys(args)).toEqual(['updates']);
    else if (command === 'chat_window_control') expect(Object.keys(args)).toEqual(['control']);
    else {
      expect(command).toBe('read_chat_window');
      expect(args).toBeUndefined();
    }
  }
});

it('renders text literally and coalesces notices during subscription and in-flight reads without idle polling', async () => {
  let initial!: (reply: unknown) => void;
  host.subscribe.mockReturnValueOnce(new Promise((done) => { initial = done; }));
  await mount();
  await notice();
  await tick(600);
  expect(host.read).not.toHaveBeenCalled();
  expect(container.textContent).toContain('Opening chat');
  await act(async () => initial(data));
  expect(container.textContent).toContain(data.messages[0]!.text);
  expect(container.textContent).toContain(data.messages[1]!.text);
  expect(container.textContent).toContain('Full message available');
  expect(container.textContent).toContain('Earlier messages');
  expect(one('img, a, script, textarea, iframe, [contenteditable]')).toBeNull();
  expect(one('[data-tauri-drag-region]')).toBeNull();
  await notice();
  let read!: (reply: unknown) => void;
  host.read.mockReturnValueOnce(new Promise((done) => { read = done; }));
  await tick(299);
  expect(host.read).not.toHaveBeenCalled();
  await tick(1);
  await notice();
  await notice();
  await tick(500);
  expect(host.read).toHaveBeenCalledTimes(1);
  await act(async () => read({ ...data, title: 'Streaming', busy: true }));
  expect(one('h1').textContent).toBe('Streaming');
  expect(container.textContent).toContain('Working');
  await tick(300);
  expect(host.read).toHaveBeenCalledTimes(2);
  expect(container.textContent).toContain('Read only');
  await tick(60_000);
  expect(host.read).toHaveBeenCalledTimes(2);
  await focus();
  expect(host.read).toHaveBeenCalledTimes(3);
});

it('fetches a finishing reply even after the last busy signal and stops polling when idle', async () => {
  host.subscribe.mockResolvedValueOnce({ ...data, busy: true, messages: [] });
  await mount();
  expect(container.textContent).toContain('Waiting for a reply');
  await tick(3999);
  expect(host.read).not.toHaveBeenCalled();
  await tick(1);
  expect(container.textContent).toContain('Review');
  await tick(10_000);
  expect(host.read).toHaveBeenCalledTimes(1);
});

it('drops the transcript and private host details on failure, pins identity across retries and ignores the old channel', async () => {
  await mount();
  host.read.mockRejectedValueOnce(new Error('Private model token'));
  await focus();
  expect(one('[role=alert]').textContent).toContain('Chat unavailable');
  expect(container.textContent).not.toMatch(/Reader title|Review|test-model|Private/);
  host.subscribe.mockResolvedValueOnce({ ...data, session_id: SESSION_ID_2, title: 'Wrong chat' });
  await retry();
  expect(container.textContent).not.toContain('Wrong chat');
  host.subscribe.mockResolvedValueOnce({ ...data, created_at: NOW + 1 });
  await retry();
  expect(container.textContent).not.toContain('Review');
  await retry();
  expect(container.textContent).toContain('Review');
  await notice(null, 0);
  await tick(600);
  expect(host.read).toHaveBeenCalledOnce();
  await notice({ command: 'send_prompt', text: 'Private' });
  expect(container.textContent).not.toMatch(/Private|Review/);
  expect(one('[role=alert]')).not.toBeNull();
});

it('times out stalled reads and drops a late reply even after a fresh connection', async () => {
  await mount();
  let finish!: (reply: unknown) => void;
  host.read.mockReturnValueOnce(new Promise((done) => { finish = done; }));
  await focus();
  await tick(12_000);
  expect(container.textContent).not.toContain('Review');
  await retry();
  await act(async () => finish({ ...data, title: 'Stale' }));
  expect(one('h1').textContent).toBe(data.title);
});

it('searches and wraps in both directions, escapes to the transcript and preserves a match while streaming', async () => {
  await mount();
  await key('f', { metaKey: true });
  const field = one('input') as HTMLInputElement;
  expect(document.activeElement).toBe(field);
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(field, 'review');
    field.dispatchEvent(new Event('input', { bubbles: true }));
  });
  const active = () => one('mark[aria-current=true]').textContent;
  expect(container.querySelectorAll('mark')).toHaveLength(3);
  expect(active()).toBe('Review');
  await key('Enter', { shiftKey: true });
  expect(active()).toBe('REVIEW');
  expect(one('.find-status').textContent).toBe('3 of 3');
  host.read.mockResolvedValueOnce({ ...data, messages: data.messages.slice(1) });
  await focus();
  expect(active()).toBe('REVIEW');
  expect(one('.find-status').textContent).toBe('2 of 2');
  await key('F3');
  expect(active()).toBe('Review');
  await key('g', { ctrlKey: true });
  expect(active()).toBe('REVIEW');
  await click(label('Next match'));
  expect(active()).toBe('Review');
  await key('Escape');
  expect(one('input, mark')).toBeNull();
  expect(document.activeElement).toBe(one('[role=region]'));
  expect(host.control).not.toHaveBeenCalled();
});

it('lets readers scroll back without jumping until the latest button is used', async () => {
  await mount();
  const log = one('[role=region]');
  Object.defineProperties(log, {
    clientHeight: { value: 360 }, scrollHeight: { value: 1000 }, scrollTop: { writable: true, value: 100 },
  });
  await act(async () => { log.dispatchEvent(new Event('scroll')); });
  host.read.mockResolvedValueOnce({ ...data, title: 'Received while reading' });
  await focus();
  expect(log.scrollTop).toBe(100);
  await click('.chat-window-latest');
  expect(log.scrollTop).toBe(1000);
  expect(one('.chat-window-latest')).toBeNull();
});

it('uses scoped Windows controls, shows the workbench explicitly and accepts only deliberate close shortcuts', async () => {
  vi.stubGlobal('navigator', { platform: 'Win32' });
  await mount();
  expect(host.control).toHaveBeenCalledWith('isMaximized');
  await click(label('Minimize window'));
  await click(label('Maximize window'));
  expect(document.documentElement.classList.contains('is-maximized')).toBe(true);
  expect(one(label('Restore window'))).not.toBeNull();
  await act(async () => button('Show workbench').click());
  await key('w', { ctrlKey: true, isComposing: true });
  await key('w', { ctrlKey: true, repeat: true });
  await key('w', { ctrlKey: true, shiftKey: true });
  await key('w', { ctrlKey: true });
  await click(label('Close window'));
  expect(host.control.mock.calls.map(([name]) => name)).toEqual([
    'isMaximized', 'minimize', 'toggleMaximize', 'workbench', 'close', 'close',
  ]);
});

it('keeps a named standalone transcript and lets F6 cross the loaded subset in both directions', async () => {
  await mount();
  const transcript = one('.chat-window-log');
  const tools = one('.chat-window-tools');
  const names = () => Array.from(transcript.querySelectorAll('article'), (row) => row.getAttribute('aria-label'));
  expect(one('main').contains(transcript)).toBe(true);
  expect(transcript.getAttribute('role')).toBe('region');
  expect(names()).toEqual(['Message 1 of 2 loaded', 'Message 2 of 2 loaded']);
  expect(transcript.querySelector('[aria-live], [role=status], [role=log]')).toBeNull();
  await act(async () => { transcript.focus(); });
  await key('F6');
  expect(tools.contains(document.activeElement)).toBe(true);
  await key('F6', { shiftKey: true });
  expect(document.activeElement).toBe(transcript);
  host.read.mockResolvedValueOnce({ ...data, send_token: SESSION_ID_2, messages: data.messages.slice(-1) });
  await notice();
  await tick(500);
  expect(names()).toEqual(['Message 1 of 1 loaded']);
  expect(document.activeElement).toBe(transcript);
  await key('F6');
  expect(document.activeElement).toBe(one('.chat-window-prompt textarea'));
  await key('F6', { shiftKey: true });
  expect(document.activeElement).toBe(transcript);
  expect(host.control).not.toHaveBeenCalled();
});

async function setFindQuery(query: string) {
  const field = one('.find-input');
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(field, query);
    field.dispatchEvent(new Event('input', { bubbles: true }));
  });
}

it('reaches the last message past 500, preserves plain text and retires vanished selections on refresh', async () => {
  const messages = [
    { ...data.messages[0], text: 'é '.repeat(1500) },
    { ...data.messages[1], text: 'Final E\u0301.' },
  ];
  const status = () => one('.find-status').textContent;
  const active = () => one('mark[aria-current=true]');
  host.subscribe.mockResolvedValueOnce({ ...data, messages });
  await mount();
  await key('f', { ctrlKey: true });
  await setFindQuery('e');
  expect(status()).toBe('1 of 1501');
  expect(container.querySelectorAll('mark')).toHaveLength(500);
  await key('g', { shiftKey: true, metaKey: true });
  expect(status()).toBe('1501 of 1501');
  expect(container.querySelectorAll('mark')).toHaveLength(500);
  expect(active().textContent).toBe('E\u0301');
  expect(active().closest('article')?.getAttribute('data-role')).toBe('assistant');
  expect([...container.querySelectorAll('.chat-window-text')].map((el) => el.textContent))
    .toEqual(messages.map((m) => m.text));
  await click(label('Next match'));
  expect(status()).toBe('1 of 1501');
  await key('F3', { shiftKey: true });
  expect(status()).toBe('1501 of 1501');
  expect(host.read).not.toHaveBeenCalled();
  host.read.mockResolvedValueOnce({ ...data, messages: messages.slice(0, 1) });
  await focus();
  expect(status()).toBe('1 of 1500');
  host.read.mockResolvedValueOnce({ ...data, messages });
  await focus();
  expect(status()).toBe('1 of 1501');
  expect(active().textContent).toBe('é');
  expect(document.activeElement).toBe(one('.find-input'));
  await setFindQuery('Full message available');
  expect(status()).toBe('No matches');
  expect(one(label('Next match'))).toHaveProperty('disabled', true);
  expect(container.querySelectorAll('mark')).toHaveLength(0);
});

it('preserves draft focus and backward selection, ignores IME shortcuts and closes without submitting', async () => {
  host.subscribe.mockResolvedValueOnce({ ...data, send_token: SESSION_ID_2 });
  await mount();
  const draft = one('textarea') as HTMLTextAreaElement;
  await act(async () => {
    draft.focus();
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(draft, 'Unsent proposal');
    draft.dispatchEvent(new Event('input', { bubbles: true }));
    draft.setSelectionRange(2, 11, 'backward');
  });
  for (const close of ['Escape', 'Close find']) {
    await key('f', { metaKey: true, isComposing: true });
    expect(document.activeElement).toBe(draft);
    await key('f', { metaKey: true });
    const field = one('.find-input');
    await setFindQuery('review');
    await key('f', { metaKey: true });
    await act(async () => { field.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true })); });
    await key('Enter');
    await key('Escape');
    expect(one('.find-status').textContent).toBe('1 of 3');
    await act(async () => { field.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true })); });
    await key('Enter', { keyCode: 229 });
    expect(one('.find-status').textContent).toBe('1 of 3');
    await key('Enter');
    expect(one('.find-status').textContent).toBe('2 of 3');
    if (close === 'Escape') await key('Escape');
    else await click(label(close));
    expect(document.activeElement).toBe(draft);
    expect([draft.value, draft.selectionStart, draft.selectionEnd, draft.selectionDirection])
      .toEqual(['Unsent proposal', 2, 11, 'backward']);
    expect(one('input, mark')).toBeNull();
  }
  expect(host.read).not.toHaveBeenCalled();
});

it('does not restore a prior draft selection or a query after a session mismatch', async () => {
  host.subscribe.mockResolvedValue({ ...data, send_token: SESSION_ID_2 });
  await mount();
  const draft = one('textarea') as HTMLTextAreaElement;
  draft.focus();
  await key('f', { ctrlKey: true });
  await setFindQuery('review');
  host.read.mockResolvedValueOnce({ ...data, session_id: SESSION_ID_2 });
  await focus();
  expect(one('.find-input, mark')).toBeNull();
  expect(one('[role="alert"]').textContent).toContain('Chat unavailable');
  await retry();
  expect(one('.find-input, mark')).toBeNull();
  expect(document.activeElement).not.toBe(one('textarea'));
});
