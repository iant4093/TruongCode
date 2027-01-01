// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { ChatWindow } from '../components/ChatWindow';
import type { ChatWindowSnapshot } from '../contract';
import { chatMatches, FIND_LIMIT, sameChatTranscript } from '../lib/chatWindow';
import { MESSAGE_ID, MESSAGE_ID_2, NOW, SESSION_ID, SESSION_ID_2 } from './fixtures';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke, Channel: class {} }));
vi.mock('@tauri-apps/api/window', () => ({ getCurrentWindow: vi.fn() }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn() }));

const data: ChatWindowSnapshot = {
  session_id: SESSION_ID, created_at: NOW, title: 'Local', model_id: 'test-model', mode: 'build',
  busy: false, truncated: false, send_token: SESSION_ID_2, messages: [
    { id: MESSAGE_ID, role: 'user', text: 'hello', clipped: false },
    { id: MESSAGE_ID_2, role: 'assistant', text: 'needle '.repeat(1200), clipped: false },
  ],
};
let host: HTMLElement;
let root: Root;
let resize: () => void;
const get = <T extends HTMLElement = HTMLElement>(selector: string) => host.querySelector<T>(selector)!;
const query = () => get<HTMLInputElement>('.find-input');
const number = () => get<HTMLInputElement>('[aria-label="Go to match number"]');
const status = () => get('.find-status').textContent;
const active = () => get('mark[aria-current=true]');

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('navigator', { platform: 'MacIntel' });
  vi.stubGlobal('ResizeObserver', class {
    constructor(callback: () => void) { resize = callback; }
    observe() {}
    disconnect() {}
  });
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  invoke.mockReset().mockResolvedValue(data);
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  expect(invoke.mock.calls.every(([name]) =>
    name === 'subscribe_chat_window' || name === 'read_chat_window')).toBe(true);
});

const mount = () => act(async () => root.render(createElement(ChatWindow)));
it('keeps detached reports quiet, out of prompt navigation and free of raw Find matches', async () => {
  const messages = [
    { ...data.messages[0], text: '<background-result shell_id="sh_01234567" status="killed" signal="15">\nprivate text\n</background-result>' },
    { ...data.messages[1], text: 'A literal <background-result> example' },
  ];
  invoke.mockResolvedValue({ ...data, messages });
  await mount();
  expect(get('.turn-background-report').textContent).toContain('Shell cancelled · signal 15');
  expect(host.querySelector('[data-prompt-turn]')).toBeNull();
  expect(host.innerHTML).not.toMatch(/private text|sh_01234567/);
  expect(chatMatches(messages, 'private').total).toBe(0);
  expect(chatMatches(messages, 'background-result').total).toBe(1);
  await refresh({ ...data, messages: [{ ...messages[0], clipped: true, text: '<background-result id=private' }] });
  expect(get('.turn-background-report').textContent).toContain('Shell report');
  expect(host.innerHTML).not.toContain('private');
});

async function refresh(snapshot: ChatWindowSnapshot) {
  invoke.mockResolvedValueOnce(snapshot);
  await act(async () => { window.dispatchEvent(new Event('focus')); });
}
const key = (key: string, rest: KeyboardEventInit = {}) => act(() => {
  document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...rest }));
});
function set(input: HTMLInputElement | HTMLTextAreaElement, value: string) {
  act(() => {
    input.focus();
    const proto = input instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
    Object.getOwnPropertyDescriptor(proto, 'value')!.set!.call(input, value);
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
}
function find(value: string) {
  key('f', { metaKey: true });
  set(query(), value);
}

it('directly locates offsets across the loaded 1 MiB, including the last UTF-16 unit', () => {
  const messages = Array.from({ length: 16 }, (_, i) => ({
    ...data.messages[0], id: String(i + 1).padStart(8, '0') + MESSAGE_ID.slice(8), text: 'x'.repeat(65536),
  }));
  const hits = chatMatches(messages, 'x');
  for (const bad of [-1, 1.1, NaN, 1048576]) expect(hits.at(bad)).toBeUndefined();
  expect(hits.at(65536)).toMatchObject({ id: messages[1].id, start: 0, end: 1 });
  const last = hits.at(1048575);
  expect(last).toEqual({ id: messages[15].id, start: 65535, end: 65536, index: 1048575 });
  expect(hits.near(last).matches).toHaveLength(FIND_LIMIT);
});

it('uses the same index only for identical rows belonging to the same loaded owner', () => {
  expect(sameChatTranscript(data, { ...structuredClone(data), title: 'renamed', send_token: null })).toBe(true);
  for (const change of [
    { session_id: SESSION_ID_2 }, { created_at: NOW + 1 }, { truncated: true },
    { messages: data.messages.slice().reverse() }, { messages: data.messages.slice(1) },
  ]) expect(sameChatTranscript(data, { ...data, ...change })).toBe(false);
  for (const change of [{ id: SESSION_ID_2 }, { text: 'HELLO' }, { clipped: true }, { role: 'assistant' as const }]) {
    expect(sameChatTranscript(data, { ...data, messages: [{ ...data.messages[0], ...change }, data.messages[1]] })).toBe(false);
  }
});

it('jumps beyond the rendered page, survives an identical poll, and preserves a backward draft selection', async () => {
  await mount();
  const draft = get<HTMLTextAreaElement>('textarea');
  set(draft, 'unsent text');
  draft.setSelectionRange(1, 7, 'backward');
  find('needle');
  set(number(), '1199');
  key('Enter', { repeat: true });
  key('Enter', { isComposing: true });
  expect(status()).toBe('1 of 1200');
  await refresh({ ...structuredClone(data), send_token: MESSAGE_ID });
  expect(number().value).toBe('1199');
  key('Enter');
  expect(status()).toBe('1199 of 1200');
  expect(host.querySelectorAll('mark')).toHaveLength(FIND_LIMIT);
  expect(active().textContent).toBe('needle');
  set(number(), '7');
  act(() => get('[aria-label="Jump to match"]').click());
  expect(status()).toBe('7 of 1200');
  key('Escape');
  key('Escape', { repeat: true });
  expect(document.activeElement).toBe(query());
  key('Escape');
  expect(document.activeElement).toBe(draft);
  expect([draft.value, draft.selectionStart, draft.selectionEnd, draft.selectionDirection])
    .toEqual(['unsent text', 1, 7, 'backward']);
});

it('keeps the first exact hit through an earlier insertion but refuses old positions after replacement', async () => {
  await mount();
  find('needle');
  const article = active().closest('article');
  set(number(), '900');
  const pending = get('[aria-label="Jump to match"]');
  await refresh({ ...data, messages: [{ ...data.messages[0], text: 'needle' }, data.messages[1]] });
  expect(status()).toBe('2 of 1201');
  expect(active().closest('article')).toBe(article);
  act(() => pending.click());
  key('Enter');
  expect(number().readOnly).toBe(true);
  expect(status()).toBe('2 of 1201');
  key('Escape');
  set(number(), '3');
  set(query(), 'lee');
  expect(number()).toBeNull();
  set(query(), 'needle');
  set(number(), '5');
  await refresh({ ...data, created_at: NOW + 1 });
  expect(get('.chat-window-find')).toBeNull();
  expect(get('[role=alert]').textContent).toContain('Chat unavailable');
});

it('keeps attached replies through local zoom before resize delivery and respects a subsequent reader', async () => {
  await mount();
  const log = get('.chat-window-log');
  const draft = get<HTMLTextAreaElement>('textarea');
  set(draft, 'keep this draft');
  draft.setSelectionRange(1, 4, 'backward');
  let offset = 800;
  Object.defineProperties(log, {
    clientHeight: { value: 200 },
    scrollHeight: { get: () => 1000 * Number(log.style.zoom) },
    scrollTop: {
      get: () => offset,
      set: (value: number) => { offset = Math.min(value, log.scrollHeight - log.clientHeight); },
    },
  });
  function notify() {
    act(() => {
      log.dispatchEvent(new Event('scroll'));
      resize();
    });
  }
  for (const top of [900, 1000]) {
    key('=', { metaKey: true, code: 'Equal' });
    notify();
    expect(log.scrollTop).toBe(top);
    expect(get('.chat-window-latest')).toBeNull();
  }
  log.scrollTop = 225;
  notify();
  key('0', { metaKey: true, code: 'Digit0' });
  notify();
  expect(log.style.zoom).toBe('1');
  expect(log.scrollTop).toBe(225);
  expect(document.activeElement).toBe(draft);
  expect([draft.value, draft.selectionStart, draft.selectionEnd, draft.selectionDirection])
    .toEqual(['keep this draft', 1, 4, 'backward']);
  act(() => get('.chat-window-latest').click());
  expect(log.scrollTop).toBe(800);
  // The native wheel has moved, but the scroll event is still queued.
  act(() => { log.dispatchEvent(new WheelEvent('wheel', { bubbles: true, deltaY: -320 })); });
  log.scrollTop -= 320;
  key('=', { metaKey: true, code: 'Equal' });
  notify();
  expect(log.scrollTop).toBe(480);
  expect(get('.chat-window-latest')).toBeTruthy();
});

it('keeps a tail match through reflow, honors assistive and pointer scrolling and reattaches on F3', async () => {
  await mount();
  const log = get('.chat-window-log');
  let content = 1000;
  let height = 200;
  Object.defineProperties(log, {
    clientHeight: { get: () => height },
    scrollHeight: { get: () => content },
    scrollTop: { value: 800, writable: true },
  });
  vi.spyOn(log, 'getBoundingClientRect').mockImplementation(() => new DOMRect(0, 0, 340, height));
  let offset = 890;
  vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (this: HTMLElement) {
    return this.tagName === 'MARK' ? new DOMRect(0, offset - log.scrollTop, 20, 20) : new DOMRect();
  });
  find('needle');
  expect(log.scrollTop).toBe(800);
  content = 1800;
  height = 160;
  offset = 1200;
  act(() => resize());
  expect(log.scrollTop).toBe(1130);
  act(() => { log.dispatchEvent(new Event('scroll')); });
  offset = 1450;
  act(() => { window.dispatchEvent(new Event('resize')); });
  expect(log.scrollTop).toBe(1380);
  act(() => {
    log.scrollTop = 140;
    log.dispatchEvent(new Event('scroll'));
    resize();
  });
  await refresh(structuredClone(data));
  expect(log.scrollTop).toBe(140);
  key('F3');
  expect(log.scrollTop).toBe(1380);
  act(() => {
    log.dispatchEvent(new WheelEvent('wheel', { bubbles: true, deltaY: 70 }));
    offset = 200;
    resize();
  });
  expect(log.scrollTop).toBe(1380);
  key('F3', { shiftKey: true });
  expect(log.scrollTop).toBe(130);
});

it('reveals only the requested compact section below the caption while retaining the reading position and draft', async () => {
  await mount();
  const panel = get('main.chat-window');
  const log = get('.chat-window-log');
  const draft = get<HTMLTextAreaElement>('textarea');
  const button = get('button.chat-window-workbench');
  expect(button.getAttribute('aria-label')).toBe('Show workbench');
  expect(button.title).toBe('Show workbench');
  set(draft, 'retain this draft');
  draft.setSelectionRange(2, 8, 'backward');
  Object.defineProperties(log, {
    scrollHeight: { value: 960 }, clientHeight: { value: 42 },
    scrollTop: { value: 317, writable: true },
  });
  act(() => { log.dispatchEvent(new Event('scroll')); });
  key('f', { metaKey: true });
  let height = 206;
  Object.defineProperties(panel, { clientHeight: { get: () => height }, scrollHeight: { value: 308 } });
  vi.spyOn(panel, 'getBoundingClientRect').mockImplementation(() => new DOMRect(0, 0, 303, height));
  vi.spyOn(get('.display-titlebar'), 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 0, 303, 51));
  function section(node: HTMLElement, top: number, size: number) {
    vi.spyOn(node, 'getBoundingClientRect').mockImplementation(() => new DOMRect(0, top - panel.scrollTop, 303, size));
  }
  section(get('.chat-window-tools'), 51, 40);
  section(get('.chat-window-find'), 91, 71);
  section(log, 162, 42);
  section(get('.chat-window-prompt'), 204, 104);
  key('l', { ctrlKey: true });
  expect(document.activeElement).toBe(draft);
  expect(panel.scrollTop).toBe(102);
  expect([draft.value, draft.selectionStart, draft.selectionEnd, draft.selectionDirection])
    .toEqual(['retain this draft', 2, 8, 'backward']);
  draft.setSelectionRange(8, 8);
  key('F6');
  expect(get('.chat-window-tools').contains(document.activeElement)).toBe(true);
  expect(panel.scrollTop).toBe(0);
  height = 188;
  act(() => resize());
  expect(panel.scrollTop).toBe(0);
  key('F6');
  expect(document.activeElement).toBe(query());
  expect(panel.scrollTop).toBe(16);
  key('Escape');
  expect(document.activeElement).toBe(draft);
  expect(panel.scrollTop).toBe(120);
  expect(log.scrollTop).toBe(317);
});
