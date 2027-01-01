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
const hide = (hidden: boolean) => act(async () => {
  vi.spyOn(document, 'hidden', 'get').mockReturnValue(hidden);
  document.dispatchEvent(new Event('visibilitychange'));
});
const mount = async () => {
  await act(async () => root.render(createElement(StrictMode, {}, createElement(ChatWindow))));
  expect(host.subscribe).toHaveBeenCalledOnce();
};
const retry = () => act(async () => button('Retry connection').click());

it('zooms only the local chat content with no additional capability or stored preference', async () => {
  vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  host.subscribe.mockResolvedValueOnce({ ...data, send_token: SESSION_ID_2 });
  await mount();
  const wheel = (selector: string) => act(async () => {
    const event = new WheelEvent('wheel', {
      bubbles: true, cancelable: true, ctrlKey: true, deltaY: 1, deltaMode: 1,
    });
    one(selector).dispatchEvent(event);
    expect(event.defaultPrevented).toBe(true);
  });
  const count = host.invoke.mock.calls.length;
  await wheel('.chat-window-log');
  const log = one('.chat-window-log');
  expect(log.parentElement).toBe(one('main.chat-window'));
  for (const area of ['.chat-window-log', '.chat-window-prompt', '.chat-window-tools']) {
    expect(one(area).style.zoom).toBe('0.9');
  }
  expect(document.body.style.getPropertyValue('--chat-window-panel-zoom')).toBe('0.9');
  expect(document.body.style.zoom).toBeFalsy();
  expect(one('.display-titlebar').style.zoom).toBeFalsy();
  expect(one('main.chat-window').style.zoom).toBeFalsy();
  await key('=', { metaKey: true, code: 'Equal' });
  expect(log.style.zoom).toBe('1');
  await wheel('.display-titlebar');
  expect(log.style.zoom).toBe('1');
  expect(document.body.style.getPropertyValue('--chat-window-panel-zoom')).toBe('1');
  expect(host.invoke.mock.calls).toHaveLength(count);
  await act(async () => root.render(null));
  expect(document.body.style.getPropertyValue('--chat-window-panel-zoom')).toBe('');
});

it('applies the detached zoom only to the two body portal panels', async () => {
  const { readFileSync } = await import('node:fs' as string) as { readFileSync(path: string, encoding: 'utf8'): string };
  const { resolve } = await import('node:path' as string) as { resolve(...parts: string[]): string };
  const css = readFileSync(resolve(expect.getState().testPath!, '../../styles/workbench.css'), 'utf8');
  const targets = [...css.replace(/\/\*[\s\S]*?\*\//g, '').matchAll(/([^{}]+)\{([^{}]+)\}/g)]
    .filter(([, , rules]) => /\bzoom:\s*var\(--chat-window-panel-zoom,\s*1\);/.test(rules))
    .flatMap(([, selector]) => selector.split(',').map(part => part.trim()));
  expect(targets).toEqual(['body > .palette-backdrop > .message-nav', 'body > .chat-window-close']);
});

it.each([false, true])('restores the portal scale after Strict Mode when still owned (replaced %s)', async replaced => {
  const name = '--chat-window-panel-zoom';
  const style = document.body.style;
  style.setProperty(name, '0.75', 'important');
  try {
    await mount();
    expect(style.getPropertyValue(name)).toBe('1');
    expect(style.getPropertyPriority(name)).toBe('');
    if (replaced) style.setProperty(name, '1.25');
    await act(async () => root.render(null));
    expect(style.getPropertyValue(name)).toBe(replaced ? '1.25' : '0.75');
    expect(style.getPropertyPriority(name)).toBe(replaced ? '' : 'important');
  } finally {
    style.removeProperty(name);
  }
});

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

it.each(['notice', 'heartbeat'])('pauses a pending %s while hidden and still updates a visible unfocused reader', async pending => {
  vi.spyOn(document, 'hasFocus').mockReturnValue(false);
  host.subscribe.mockResolvedValueOnce({ ...data, busy: true, messages: [] });
  await mount();
  if (pending === 'notice') await notice();
  await hide(true);
  await tick(5000);
  await notice();
  await notice();
  await focus();
  await tick(60_000);
  expect(host.read).not.toHaveBeenCalled();
  await hide(false);
  await hide(false);
  expect(container.textContent).toContain('Review');
  await tick(5000);
  expect(host.read).toHaveBeenCalledOnce();
  host.read.mockResolvedValueOnce({ ...data, title: 'Side by side' });
  await notice();
  await tick(300);
  expect(one('h1').textContent).toBe('Side by side');
  expect(host.read).toHaveBeenCalledTimes(2);
  expect(host.subscribe).toHaveBeenCalledOnce();
});

it.each(['subscribe', 'refresh'])('discards an in-flight %s across hide and coalesces focus while revalidating', async action => {
  let late!: (value: ChatWindowSnapshot) => void;
  let fresh!: (value: ChatWindowSnapshot) => void;
  host[action === 'subscribe' ? 'subscribe' : 'read'].mockReturnValueOnce(
    new Promise<ChatWindowSnapshot>(resolve => { late = resolve; }),
  );
  await mount();
  if (action === 'refresh') await focus();
  const initial = host.read.mock.calls.length;
  host.read.mockReturnValueOnce(new Promise<ChatWindowSnapshot>(resolve => { fresh = resolve; }));
  await hide(true);
  await notice();
  await hide(false);
  expect(host.read).toHaveBeenCalledTimes(initial);
  await act(async () => late({ ...data, title: 'Outdated', send_token: SESSION_ID_2 }));
  expect(host.read).toHaveBeenCalledTimes(initial + 1);
  expect(container.textContent).not.toContain('Outdated');
  expect(one('textarea')).toBeNull();
  await focus();
  await act(async () => fresh({ ...data, title: 'Fresh' }));
  await tick(5000);
  expect(one('h1').textContent).toBe('Fresh');
  expect(host.read).toHaveBeenCalledTimes(initial + 1);
});

it('subscribes even when initially hidden and never revives a disposed observation', async () => {
  await hide(true);
  await mount();
  expect(container.textContent).toContain('Opening chat');
  await notice();
  await tick(60_000);
  expect(host.read).not.toHaveBeenCalled();
  await hide(false);
  expect(host.read).toHaveBeenCalledOnce();
  expect(container.textContent).toContain('Review');
  await hide(true);
  await act(async () => root.render(null));
  await notice();
  await hide(false);
  await focus();
  await tick(5000);
  expect(host.read).toHaveBeenCalledOnce();
});

it('still rejects a replaced chat or a malformed notice while hidden', async () => {
  await mount();
  let late!: (value: ChatWindowSnapshot) => void;
  host.read.mockReturnValueOnce(new Promise<ChatWindowSnapshot>(resolve => { late = resolve; }));
  await focus();
  await hide(true);
  await act(async () => late({ ...data, created_at: NOW + 1 }));
  expect(container.textContent).toContain('Chat unavailable');
  await hide(false);
  await retry();
  await hide(true);
  await notice('invalid');
  expect(container.textContent).not.toContain('Review');
  await hide(false);
  await tick(4000);
  expect(host.read).toHaveBeenCalledOnce();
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

it.each(['resize first', 'scroll first', 'all visible', 'End', 'Latest', 'reader'] as const)(
  'keeps the original detached message through a temporary bottom clamp unless the reader takes over (%s)', async mode => {
    const initial = { ...data, truncated: false };
    host.subscribe.mockResolvedValueOnce(initial);
    await mount();
    const log = one('.chat-window-log');
    let width = 400;
    let height = 140;
    let content = 1000;
    let top = 600;
    Object.defineProperties(log, {
      clientWidth: { get: () => width },
      clientHeight: { get: () => height },
      scrollHeight: { get: () => content },
      scrollTop: { get: () => top, set(value: number) { top = Math.max(0, Math.min(value, content - height)); } },
    });
    log.getBoundingClientRect = () => new DOMRect(0, 0, width, height);
    one('article[data-role="user"]').getBoundingClientRect = () => new DOMRect(0, -top, width, 210);
    one('article[data-role="assistant"]').getBoundingClientRect = () => new DOMRect(0, 270 - top, width, 700);
    const notify = () => act(() => { log.dispatchEvent(new Event('scroll')); });
    const resize = () => act(() => { window.dispatchEvent(new Event('resize')); });
    notify();
    expect(one('.chat-window-latest')).not.toBeNull();
    width = 780;
    height = mode === 'all visible' || mode === 'End' ? 1000 : 650;
    top = content - height;
    if (mode === 'scroll first') notify();
    resize();
    notify();
    expect(top).toBe(content - height);
    expect(one('.chat-window-latest')).not.toBeNull();
    if (mode === 'Latest') await click('.chat-window-latest');
    if (mode === 'End') {
      log.focus();
      await key('End');
    }
    if (mode === 'reader') {
      top = 100; // Assistive scroll without a preceding wheel or key.
      notify();
    }
    host.read.mockResolvedValueOnce({
      ...initial, messages: [initial.messages[0], { ...initial.messages[1], text: 'Review. REVIEW. Live suffix' }],
    });
    await focus();
    width = 400;
    height = 140;
    content = 1150;
    resize();
    notify();
    const latest = mode === 'Latest' || mode === 'End';
    expect(top).toBe(latest ? 1010 : mode === 'reader' ? 100 : 600);
    expect(!!one('.chat-window-latest')).toBe(!latest);
    if (mode === 'End') expect(document.activeElement).toBe(log);
  },
);

it('preserves a selected draft on pointer Jump to latest and leaves keyboard focus on the detached log', async () => {
  const snapshot = { ...data, send_token: SESSION_ID_2 };
  host.subscribe.mockResolvedValueOnce(snapshot);
  await mount();
  const log = one('.chat-window-log');
  const draft = one('textarea') as HTMLTextAreaElement;
  Object.defineProperties(log, {
    clientHeight: { value: 360 }, scrollHeight: { value: 1000 }, scrollTop: { writable: true, value: 100 },
  });
  await act(async () => {
    draft.focus();
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(draft, 'Local unsent text');
    draft.dispatchEvent(new Event('input', { bubbles: true }));
    draft.setSelectionRange(1, 6, 'backward');
    log.dispatchEvent(new Event('scroll'));
  });
  const latest = one('.chat-window-latest');
  expect(latest.dispatchEvent(new MouseEvent('mousedown', { button: 0, bubbles: true, cancelable: true }))).toBe(false);
  await click('.chat-window-latest');
  expect(document.activeElement).toBe(draft);
  expect(log.scrollTop).toBe(1000);
  await key('f', { metaKey: true });
  await setFindQuery('review');
  await act(async () => { log.scrollTop = 100; log.dispatchEvent(new Event('scroll')); });
  await act(async () => { one('.chat-window-latest').focus(); });
  await click('.chat-window-latest');
  expect(one('.chat-window-find')).toBeNull();
  expect(document.activeElement).toBe(log);
  expect(log.scrollTop).toBe(1000);
  await key('F6');
  expect(document.activeElement).toBe(draft);
  host.read.mockResolvedValueOnce({ ...snapshot, title: 'After the jump' });
  await focus();
  expect(document.activeElement).toBe(draft);
  expect([draft.value, draft.selectionStart, draft.selectionEnd, draft.selectionDirection])
    .toEqual(['Local unsent text', 1, 6, 'backward']);
  expect(host.invoke.mock.calls.some(([cmd]) => cmd === 'chat_window_prompt')).toBe(false);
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

it('brings the exact detached draft back with physical Control+L without losing the query or caret', async () => {
  host.subscribe.mockResolvedValueOnce({ ...data, send_token: SESSION_ID_2 });
  await mount();
  const draft = one('textarea') as HTMLTextAreaElement;
  const log = one('.chat-window-log');
  expect(draft.getAttribute('aria-keyshortcuts')).toContain('Control+L');
  await act(async () => {
    draft.focus();
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(draft, 'Local unsent text');
    draft.dispatchEvent(new Event('input', { bubbles: true }));
    draft.setSelectionRange(1, 6, 'backward');
  });
  await key('f', { metaKey: true });
  await setFindQuery('review');
  const query = one('.find-input') as HTMLInputElement;
  query.setSelectionRange(2, 2);
  log.scrollTop = 146;
  for (const options of [{ altKey: true }, { metaKey: true }, { shiftKey: true }, { code: 'KeyJ' },
    { isComposing: true }, { keyCode: 229 }, { repeat: true }]) {
    await key('l', { ctrlKey: true, ...options });
    expect(document.activeElement).toBe(query);
  }
  await key('l', { metaKey: true });
  expect(document.activeElement).toBe(query);
  await key('д', { ctrlKey: true, code: 'KeyL' });
  expect(document.activeElement).toBe(draft);
  expect([draft.value, draft.selectionStart, draft.selectionEnd, draft.selectionDirection])
    .toEqual(['Local unsent text', 1, 6, 'backward']);
  expect(query.value).toBe('review');
  expect(query.selectionStart).toBe(2);
  expect(log.scrollTop).toBe(146);
  await key('F6');
  expect(document.activeElement).toBe(draft);
  log.focus();
  await key('L', { ctrlKey: true });
  expect(document.activeElement).toBe(draft);
  expect(host.control).not.toHaveBeenCalled();
});

it('cycles the detached Find group both ways without committing a number or disturbing a composition', async () => {
  host.subscribe.mockResolvedValueOnce({ ...data, send_token: SESSION_ID_2 });
  await mount();
  const tools = one('.chat-window-tools');
  const draft = one('textarea');
  const log = one('.chat-window-log');
  await key('f', { ctrlKey: true });
  await setFindQuery('review');
  const query = one('.find-input') as HTMLInputElement;
  query.setSelectionRange(3, 3);
  expect(one('.chat-window-find').getAttribute('aria-keyshortcuts')).toBe('F6 Shift+F6');
  await key('F6', { shiftKey: true });
  expect(tools.contains(document.activeElement)).toBe(true);
  for (const next of [query, log, draft]) {
    await key('F6');
    expect(document.activeElement).toBe(next);
  }
  await act(async () => { draft.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true })); });
  await key('F6');
  expect(document.activeElement).toBe(draft);
  await act(async () => { draft.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true })); });
  for (const next of [log, query]) {
    await key('F6', { shiftKey: true });
    expect(document.activeElement).toBe(next);
  }
  expect([query.value, query.selectionStart]).toEqual(['review', 3]);
  const number = one('.find-preview-number') as HTMLInputElement;
  await act(async () => {
    number.focus();
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(number, '3');
    number.dispatchEvent(new Event('input', { bubbles: true }));
  });
  await key('F6');
  await key('l', { ctrlKey: true });
  expect(document.activeElement).toBe(number);
  expect(number.value).toBe('3');
  expect(one('.find-status').textContent).toBe('1 of 3');
  expect(host.control).not.toHaveBeenCalled();
});

it('keeps focus off a paused, stale or covered prompt and protects a transcript selection', async () => {
  const available = { ...data, send_token: SESSION_ID_2 };
  host.subscribe.mockResolvedValueOnce(available);
  await mount();
  const log = one('.chat-window-log');
  const draft = one('textarea') as HTMLTextAreaElement;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(draft, 'Retained');
    draft.dispatchEvent(new Event('input', { bubbles: true }));
    log.focus();
  });
  const selection = document.getSelection()!;
  selection.selectAllChildren(one('article'));
  await key('l', { ctrlKey: true });
  expect(document.activeElement).toBe(log);
  expect(selection.isCollapsed).toBe(false);
  selection.removeAllRanges();
  const overlay = document.createElement('div');
  overlay.setAttribute('role', 'alertdialog');
  container.append(overlay);
  await key('l', { ctrlKey: true });
  await key('F6');
  expect(document.activeElement).toBe(log);
  overlay.remove();
  host.read.mockResolvedValueOnce({ ...data, send_token: null, busy: true });
  await notice();
  await key('l', { ctrlKey: true });
  expect(document.activeElement).toBe(log);
  await tick(300);
  expect(draft.readOnly).toBe(true);
  expect(draft.hasAttribute('aria-keyshortcuts')).toBe(false);
  await key('l', { ctrlKey: true });
  expect(document.activeElement).toBe(log);
  await key('F6');
  expect(one('.chat-window-tools').contains(document.activeElement)).toBe(true);
  host.read.mockResolvedValueOnce(available);
  await focus();
  expect(one('.chat-window-tools').contains(document.activeElement)).toBe(true);
  await key('l', { ctrlKey: true });
  expect(document.activeElement).toBe(draft);
  expect(draft.value).toBe('Retained');
  expect(host.control).not.toHaveBeenCalled();
});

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

it('keeps WebKit pinch inside the detached chat without scaling its caption buttons or writing preferences', async () => {
  vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  host.subscribe.mockResolvedValueOnce({ ...data, send_token: SESSION_ID_2 });
  await mount();
  const count = host.invoke.mock.calls.length;
  const pinch = (name: string, scale: number) => act(async () => {
    const event = Object.assign(new Event('gesture' + name, { bubbles: true, cancelable: true }), { scale });
    one('.chat-window-log').dispatchEvent(event);
    expect(event.defaultPrevented).toBe(true);
  });
  await pinch('start', 1);
  await pinch('change', 0.89);
  expect(one('.chat-window-log').style.zoom).toBe('0.9');
  await pinch('change', 0.99);
  await pinch('end', 0.99);
  expect(one('.chat-window-log').style.zoom).toBe('1');
  expect(one('.display-titlebar').style.zoom).toBeFalsy();
  expect(host.invoke).toHaveBeenCalledTimes(count);
});
