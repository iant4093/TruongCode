// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { ChatWindow } from '../components/ChatWindow';
import type { ChatWindowSnapshot } from '../contract';
import { effectiveKeymap, resolveKeymapAction } from '../lib/keymap';
import { MESSAGE_ID, MESSAGE_ID_2, NOW, SESSION_ID, SESSION_ID_2 } from './fixtures';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke, Channel: class {} }));
vi.mock('@tauri-apps/api/window', () => ({ getCurrentWindow: vi.fn() }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn() }));

const state: ChatWindowSnapshot = {
  session_id: SESSION_ID, created_at: NOW, title: 'Local', model_id: 'test-model', mode: 'build',
  busy: false, truncated: true, send_token: SESSION_ID_2, messages: [
    { id: MESSAGE_ID, role: 'user', text: 'First request', clipped: false },
    { id: MESSAGE_ID_2, role: 'assistant', text: 'Not a prompt', clipped: false },
    { id: SESSION_ID, role: 'user', text: '<fix> Second request', clipped: true },
    { id: SESSION_ID_2, role: 'assistant', text: 'Streaming', clipped: false },
  ],
};
let container: HTMLElement;
let root: Root;
const get = <T extends HTMLElement = HTMLElement>(selector: string) => document.querySelector<T>(selector)!;
const log = () => get('.chat-window-log');
const trigger = () => get<HTMLButtonElement>('[aria-label="Jump to message"][aria-haspopup]');
const field = () => get<HTMLInputElement>('input[role=combobox]');
const dialog = () => get('[role=dialog]');
const active = () => get('article[aria-current=true]');
const users = () => [...container.querySelectorAll<HTMLElement>('article[data-prompt-turn]')];
const draft = () => get<HTMLTextAreaElement>('textarea');
const pickerRow = () => get('[role=option][aria-selected=true]');

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('navigator', { platform: 'MacIntel', userAgent: 'Macintosh' });
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
  invoke.mockReset().mockResolvedValue(state);
});
afterEach(() => {
  act(() => root.unmount());
  container.remove();
  vi.unstubAllGlobals();
  expect(dialog()).toBeNull();
  expect(invoke.mock.calls.every(([command]) => ['read_chat_window', 'subscribe_chat_window',
    'chat_window_control'].includes(command))).toBe(true);
});

async function mount() {
  await act(async () => root.render(createElement(ChatWindow)));
  // jsdom has no native inert property. Supply the browser's initial value.
  get('main').inert = false;
  const pane = log();
  Object.defineProperties(pane, {
    clientHeight: { value: 220 },
    scrollHeight: { value: 1250 },
    scrollTop: { writable: true, value: 1030 },
  });
  pane.getBoundingClientRect = () => new DOMRect(10, 0, 360, 220);
  users().forEach((el, index) => {
    el.getBoundingClientRect = () => new DOMRect(10, 200 + index * 440 - pane.scrollTop, 360, 100);
  });
  pane.focus();
}
async function refresh(next: ChatWindowSnapshot) {
  invoke.mockResolvedValueOnce(next);
  await act(async () => { window.dispatchEvent(new Event('focus')); });
}
function key(key: string, init: KeyboardEventInit = {}, altGraph = false) {
  const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...init });
  if (altGraph) Object.defineProperty(event, 'getModifierState', { value: (k: string) => k === 'AltGraph' });
  act(() => { document.activeElement!.dispatchEvent(event); });
  return event;
}
async function ready() {
  await act(async () => { await vi.dynamicImportSettled(); });
  expect(document.activeElement).toBe(field());
  expect(get('main').inert).toBe(true);
}
async function open() {
  act(() => trigger().click());
  await ready();
}
function fill(el: HTMLInputElement | HTMLTextAreaElement, value: string) {
  const proto = el instanceof HTMLInputElement ? HTMLInputElement.prototype : HTMLTextAreaElement.prototype;
  act(() => {
    el.focus();
    Object.getOwnPropertyDescriptor(proto, 'value')!.set!.call(el, value);
    el.dispatchEvent(new Event('input', { bubbles: true }));
  });
}

it.each([true, false])('uses the default platform shortcuts and separately focuses each prompt and latest (Mac %s)', async mac => {
  if (!mac) vi.stubGlobal('navigator', { platform: 'Win32', userAgent: 'Windows' });
  await mount();
  const mod = mac ? { metaKey: true } : { ctrlKey: true };
  const prev = () => key('[', { ...mod, code: 'BracketLeft', altKey: true });
  const next = () => key(']', { ...mod, code: 'BracketRight', altKey: true });
  const bindings = effectiveKeymap({}, mac);
  expect(resolveKeymapAction(prev(), bindings)).toBe('previousMessage');
  expect(log().scrollTop).toBe(624);
  expect(document.activeElement).toBe(users()[1]);
  expect(active()).toBe(users()[1]);
  expect(get('.chat-window-tools .sr-only').textContent).toBe('Prompt 2 of 2 loaded');
  prev();
  expect(document.activeElement).toBe(users()[0]);
  expect(log().scrollTop).toBe(184);
  expect(resolveKeymapAction(next(), bindings)).toBe('nextMessage');
  expect(active()).toBe(users()[1]);
  next();
  expect(document.activeElement).toBe(log());
  expect(active()).toBeNull();
  expect(log().scrollTop).toBe(log().scrollHeight);
  expect(resolveKeymapAction(key('J', { ...mod, shiftKey: true, code: 'KeyJ' }), bindings)).toBe('jumpMessage');
  await ready();
  key('Escape');
  expect(document.activeElement).toBe(log());
  expect(get('main').inert).toBe(false);
});

it('keeps Jump at the local scale while it owns the keyboard', async () => {
  await mount();
  key('=', { metaKey: true, code: 'Equal' });
  const scale = () => document.body.style.getPropertyValue('--chat-window-panel-zoom');
  expect(scale()).toBe('1.1');
  key('J', { shiftKey: true, metaKey: true, code: 'KeyJ' });
  await ready();
  expect(dialog()).toBe(get('body > .palette-backdrop > .message-nav'));
  key('-', { metaKey: true, code: 'Minus' });
  expect(scale()).toBe('1.1');
  expect(document.activeElement).toBe(field());
  key('Escape');
  expect(document.activeElement).toBe(log());
  key('-', { metaKey: true, code: 'Minus' });
  expect(scale()).toBe('1');
});

it('uses visible, bounded prompts without dates and retains the selected row as assistants stream', async () => {
  await mount();
  await open();
  expect(dialog().textContent).toContain('2 loaded prompts. Some messages or text are omitted.');
  expect(dialog().textContent).not.toContain('Not a prompt');
  expect(dialog().querySelector('time,fix')).toBeNull();
  expect(pickerRow().textContent).toContain('<fix> Second request');
  key('ArrowDown');
  const before = pickerRow();
  expect(before.textContent).toContain('First request');
  const update = structuredClone(state);
  update.messages[3].text += ' more';
  await refresh(update);
  expect(pickerRow()).toBe(before);
  key('Enter', { repeat: true });
  key('Enter', { isComposing: true });
  key('f', { metaKey: true });
  expect(get('.chat-window-find')).toBeNull();
  expect(pickerRow()).toBe(before);
  key('Enter');
  expect(document.activeElement).toBe(users()[0]);
  expect(dialog()).toBeNull();
  await refresh({ ...update, title: 'another title' });
  expect(active()).toBe(users()[0]);
  expect(log().scrollTop).toBe(184);
  act(() => { log().scrollTop = 315; log().dispatchEvent(new Event('scroll')); });
  expect(active()).toBeNull();
});

it('leaves IME, AltGr, editors, selections and other modal shortcuts alone', async () => {
  await mount();
  const jump = { metaKey: true, shiftKey: true, code: 'KeyJ' };
  for (const event of [{ isComposing: true }, { keyCode: 229 }]) {
    expect(key('J', { ...jump, ...event }).defaultPrevented).toBe(false);
  }
  expect(key('J', jump, true).defaultPrevented).toBe(false);
  const range = document.createRange();
  range.selectNodeContents(users()[0]);
  document.getSelection()!.removeAllRanges();
  document.getSelection()!.addRange(range);
  expect(document.getSelection()!.toString()).toContain('First request');
  expect(key('J', jump).defaultPrevented).toBe(false);
  document.getSelection()!.removeAllRanges();
  const modal = document.body.appendChild(document.createElement('div'));
  modal.setAttribute('aria-modal', 'true');
  expect(key('J', jump).defaultPrevented).toBe(false);
  modal.remove();
  fill(draft(), 'Preserve my draft');
  draft().setSelectionRange(2, 10, 'backward');
  expect(key('J', jump).defaultPrevented).toBe(false);
  expect(dialog()).toBeNull();
  await open();
  fill(field(), '#1');
  act(() => pickerRow().click());
  expect(document.activeElement).toBe(draft());
  expect([draft().value, draft().selectionStart, draft().selectionEnd, draft().selectionDirection])
    .toEqual(['Preserve my draft', 2, 10, 'backward']);
  expect(active()).toBe(users()[0]);
  key('f', { metaKey: true });
  expect(trigger().disabled).toBe(true);
  expect(key('J', jump).defaultPrevented).toBe(false);
  expect(dialog()).toBeNull();
});

it('cancels changed user content and owner changes and refuses hidden targets', async () => {
  await mount();
  await open();
  const retired = pickerRow();
  const changed = structuredClone(state);
  changed.messages[2].text += ' changed';
  await refresh(changed);
  expect(dialog()).toBeNull();
  act(() => retired.click());
  expect(active()).toBeNull();
  expect(log().scrollTop).toBe(log().scrollHeight);
  // A real WebView clamps a scroll-to-bottom to the viewport at assignment.
  log().scrollTop = log().scrollHeight - log().clientHeight;
  log().focus();
  await open();
  users()[1].hidden = true;
  key('Enter');
  expect(active()).toBeNull();
  expect(log().scrollTop).toBe(1030);
  users()[1].hidden = false;
  await open();
  await refresh({ ...changed, session_id: SESSION_ID_2 });
  expect(dialog()).toBeNull();
  expect(get('main').inert).toBe(false);
  expect(get('[role=alert]').textContent).toContain('Chat unavailable');
});

async function focusedRequest() {
  await mount();
  const pane = log();
  let width = 780;
  Object.defineProperty(pane, 'clientWidth', { get: () => width });
  pane.getBoundingClientRect = () => new DOMRect(10, 0, width, 220);
  const article = users()[1];
  article.getBoundingClientRect = () => new DOMRect(10, (width < 500 ? 920 : 640) - pane.scrollTop, width, 100);
  key('[', { metaKey: true, code: 'BracketLeft', altKey: true });
  expect(document.activeElement).toBe(article);
  expect(pane.scrollTop).toBe(624);
  return {
    pane, article,
    resize: (size: number, scrollFirst = false) => act(() => {
      width = size;
      if (scrollFirst) pane.dispatchEvent(new Event('scroll'));
      window.dispatchEvent(new Event('resize'));
      pane.dispatchEvent(new Event('scroll'));
    }),
  };
}

it.each([true, false])('keeps only the clipped keyboard prompt in view after reflow (scroll first %s)', async first => {
  const { pane, article, resize } = await focusedRequest();
  pane.scrollTop = 592;
  resize(700);
  expect(pane.scrollTop).toBe(592); // Already visible after native anchoring.
  const stream = structuredClone(state);
  stream.messages[3].text += ' more';
  await refresh(stream);
  pane.scrollTop = 550;
  resize(400, first);
  expect(pane.scrollTop).toBe(904);
  expect(article.getBoundingClientRect().top).toBe(16);
  expect(document.activeElement).toBe(article);
  expect(active()).toBe(article);
  resize(780, first);
  expect(pane.scrollTop).toBe(624);
  key(']', { metaKey: true, code: 'BracketRight', altKey: true });
  expect(document.activeElement).toBe(pane);
  expect(active()).toBeNull();
  resize(400);
  expect(pane.scrollTop).toBe(pane.scrollHeight);
});

it.each(['wheel', 'keyboard', 'edit', 'picker', 'Find', 'selection', 'changed', 'stale', 'owner'] as const)(
  'does not reclaim a keyboard destination after %s takes over', async mode => {
    const { pane, article, resize } = await focusedRequest();
    if (mode === 'wheel') act(() => { pane.dispatchEvent(new WheelEvent('wheel', { deltaY: -60, bubbles: true })); });
    if (mode === 'keyboard') key('PageUp');
    if (mode === 'edit') fill(draft(), 'Never replace this draft');
    if (mode === 'picker') {
      key('J', { metaKey: true, shiftKey: true, code: 'KeyJ' });
      await ready();
      key('Escape');
      expect(document.activeElement).toBe(article);
    }
    if (mode === 'Find') key('f', { metaKey: true });
    if (mode === 'selection') document.getSelection()!.selectAllChildren(article);
    if (mode === 'changed') {
      const changed = structuredClone(state);
      changed.messages[2].text += ' revised';
      await refresh(changed);
    }
    if (mode === 'stale') article.querySelector('.chat-window-text')!.textContent = 'Replaced in this view';
    if (mode === 'owner') await refresh({ ...state, session_id: SESSION_ID_2 });
    const before = document.activeElement;
    resize(400);
    expect(pane.scrollTop).toBe(624);
    expect(document.activeElement).toBe(before);
    if (mode === 'edit') expect(draft().value).toBe('Never replace this draft');
    if (mode === 'owner') expect(pane.isConnected).toBe(false);
    if (mode === 'selection') document.getSelection()!.removeAllRanges();
  },
);
