// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import { getContextMenuRequest, hideContextMenu } from '../components/ContextMenu';
import { PREFS_STORAGE_KEY } from '../lib/preferences';
import { MESSAGE_ID, NOW, session, snapshot, userMessage } from './fixtures';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));

const scrollIntoView = Element.prototype.scrollIntoView;
let root: Root;
let host: HTMLElement;
const one = (query: string) => document.querySelector<HTMLElement>(query)!;
const button = () => one('.application-menu-button');
const menu = () => document.getElementById('application-menu');
const input = () => one('.composer-input') as HTMLTextAreaElement;

async function key(key: string, init: KeyboardEventInit = {}, type = 'keydown') {
  const event = new KeyboardEvent(type, { key, cancelable: true, bubbles: true, ...init });
  await act(async () => { document.activeElement!.dispatchEvent(event); });
  return event;
}

const altDown = (code = 'AltLeft') => key('Alt', { code, altKey: true });
const altUp = (code = 'AltLeft') => key('Alt', { code }, 'keyup');

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  Element.prototype.scrollIntoView = vi.fn();
  localStorage.clear();
  host = document.createElement('div');
  document.body.appendChild(host);
  root = createRoot(host);
});

afterEach(() => {
  act(() => { root.unmount(); hideContextMenu(); });
  host.remove();
  Element.prototype.scrollIntoView = scrollIntoView;
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  localStorage.clear();
  expect(invoke.mock.calls.filter(([cmd]) => ['send_prompt', 'cancel_turn', 'new_session', 'set_model'].includes(cmd))).toEqual([]);
});

async function mount(preferences = {}, blank = false) {
  const chat = session({ title: 'Active' });
  const page = blank ? snapshot({ session: null, sessions: [], workspace_path: '' }) : snapshot({
    session: chat, sessions: [chat], messages: [userMessage(MESSAGE_ID, 'Question', NOW, chat.id)],
  });
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
    ...(!blank && { openTabs: [{ id: chat.title, sessionId: chat.id }], activeTabId: chat.title }), ...preferences,
  }));
  invoke.mockReset().mockImplementation(async (cmd: string) => {
    switch (cmd) {
      case 'bootstrap': return page;
      case 'screen_reader_active': return false;
      case 'get_home_overview': return { workspace_path: page.workspace_path, projects: [], sessions: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_projects': case 'list_empty_sessions': case 'pending_questions': case 'pending_secret_requests': return [];
      default: throw new Error('Unexpected command ' + cmd);
    }
  });
  await act(async () => root.render(createElement(App)));
  await act(async () => input().focus());
}

it.each([
  ['side', true, '.sidebar-brand-row'],
  ['side', false, '.sidebar-rail'],
  ['top', true, '.top-tabs-row'],
  ['inbox', true, '.sidebar-brand-row'],
] as const)('offers one keyboard menu in %s, sidebar visible %s', async (interfaceLayout, sidebarVisible, region) => {
  await mount({ interfaceLayout, sidebarVisible });
  expect(document.querySelectorAll('.application-menu-button')).toHaveLength(1);
  expect(button().closest(region)).toBeTruthy();
  expect(button().getAttribute('aria-keyshortcuts')).toBe('Alt F10');
  expect((await key('F10')).defaultPrevented).toBe(true);
  expect(menu()?.getAttribute('aria-label')).toBe('Application menu');
  expect(button().getAttribute('aria-controls')).toBe(menu()?.id);
  expect(document.activeElement?.getAttribute('data-menu-item')).toBe('commands');
  await key('End');
  expect(document.activeElement?.getAttribute('data-menu-item')).toBe('settings');
  await key('F10', { repeat: true });
  expect(menu()).toBeTruthy();
  await key('F10');
  expect(menu()).toBeNull();
  expect(document.activeElement).toBe(input());
  expect((await altDown()).defaultPrevented).toBe(false);
  expect(menu()).toBeNull();
  expect((await altUp()).defaultPrevented).toBe(true);
  expect(menu()).toBeTruthy();
  const item = document.activeElement;
  expect((await altDown('AltRight')).defaultPrevented).toBe(false);
  expect(menu()).toBeTruthy();
  expect((await altUp('AltRight')).defaultPrevented).toBe(false);
  expect(menu()).toBeTruthy();
  expect(document.activeElement).toBe(item);
  expect((await altDown()).defaultPrevented).toBe(false);
  expect((await altUp()).defaultPrevented).toBe(true);
  expect(menu()).toBeNull();
  expect(document.activeElement).toBe(input());
});

it('reserves Right Alt and unlocated or mismatched Alt for input methods', async () => {
  await mount();
  for (const [code, location] of [['AltRight', 2], ['AltRight', 0], ['', 0], ['AltLeft', 2]] as const) {
    expect((await key('Alt', { code, location, altKey: true })).defaultPrevented).toBe(false);
    expect((await key('Alt', { code, location }, 'keyup')).defaultPrevented).toBe(false);
    expect(menu()).toBeNull();
    expect(document.activeElement).toBe(input());
  }
  await altDown();
  await key('Alt', { code: 'AltLeft', location: 2, altKey: true, repeat: true });
  await altUp();
  expect(menu()).toBeNull();
  await key('Alt', { code: 'AltLeft', location: 1, altKey: true });
  expect((await key('Alt', { code: 'AltLeft', location: 1 }, 'keyup')).defaultPrevented).toBe(true);
  expect(menu()).toBeTruthy();
  expect(button().title).toContain('Left Alt');
  await key('F10');
  expect(menu()).toBeNull();
  expect(document.activeElement).toBe(input());
});

it('supports blank chats with no workspace and returns to the invoking control', async () => {
  await mount({}, true);
  expect(one('.session-panel-header')).toBeNull();
  await key('F10');
  await key('Tab');
  expect(menu()).toBeNull();
  expect(document.activeElement).toBe(input());
  await act(async () => button().focus());
  await key('ArrowDown');
  expect(menu()).toBeTruthy();
  await key('Escape');
  expect(document.activeElement).toBe(button());
});

it('ignores interrupted, modified or unmatched Alt, repeats, IME and protected surfaces', async () => {
  await mount();
  await altUp();
  await altDown();
  await altUp('AltRight');
  await altDown();
  await key('q', { altKey: true, code: 'KeyQ' });
  await altUp();
  await altDown();
  input().addEventListener('keydown', (event) => event.stopPropagation(), { once: true });
  await key('Space', { altKey: true });
  await altUp();
  await altDown();
  document.dispatchEvent(new Event('pointerdown', { bubbles: true }));
  await altUp();
  await altDown();
  await act(async () => window.dispatchEvent(new Event('blur')));
  await altUp();
  await key('Alt', { ctrlKey: true, altKey: true });
  await altUp('');
  await key('F10', { repeat: true });
  await key('F10', { ctrlKey: true });
  await key('F10', { isComposing: true });
  input().addEventListener('keydown', (event) => event.preventDefault(), { once: true });
  await key('F10');
  expect(menu()).toBeNull();
  const guard = document.createElement('span');
  document.body.appendChild(guard);
  try {
    for (const kind of ['composer-popup', 'dictation-status', 'terminal-leader', 'shortcut-row is-recording']) {
      guard.className = kind;
      await key('F10');
      await altDown();
      await altUp();
      expect(menu()).toBeNull();
    }
    guard.tabIndex = 0;
    for (const kind of ['terminal-panel', 'xterm', 'browser']) {
      guard.className = kind;
      if (kind === 'browser') guard.dataset.browserPanel = '';
      await act(async () => guard.focus());
      await key('F10');
      await altDown();
      await altUp();
      expect(menu()).toBeNull();
    }
  } finally { guard.remove(); }
});

it('defers to a custom F10 and leaves modal focus and other context menus alone', async () => {
  await mount({ keymapOverrides: { commandPalette: ['F10'] } });
  expect(button().getAttribute('aria-keyshortcuts')).toBe('Alt');
  await key('F10');
  expect(one('[aria-modal="true"]')).toBeTruthy();
  await altDown();
  await altUp();
  expect(menu()).toBeNull();
  await key('Escape');
  await act(async () => input().focus());
  await key('F10', { shiftKey: true });
  expect(getContextMenuRequest()?.menuId).toBe('edit-context-menu');
  await altDown();
  await altUp();
  expect(menu()).toBeNull();
});

it('uses the original focus for nested picker dismissal without modifying the selection', async () => {
  await mount();
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(input(), 'local draft');
    input().dispatchEvent(new Event('input', { bubbles: true }));
    input().setSelectionRange(2, 5);
  });
  await key('F10');
  await act(async () => one('[data-menu-item="model"]').click());
  expect(menu()).toBeNull();
  expect(one('.model-picker-row')).toBeTruthy();
  await key('Escape');
  await act(async () => { await new Promise(requestAnimationFrame); });
  expect(document.activeElement).toBe(input());
  expect(input().value).toBe('local draft');
  expect([input().selectionStart, input().selectionEnd]).toEqual([2, 5]);
});

it('cancels a pending Alt tap on focus change and leaves pointer and navigation choices in place', async () => {
  await mount();
  const home = one('.sidebar-brand');
  await altDown();
  await act(async () => { home.focus(); input().focus(); });
  await altUp();
  expect(menu()).toBeNull();
  await key('F10');
  const commands = getContextMenuRequest()!.sections[0].items[0];
  await act(async () => home.focus());
  expect(menu()).toBeNull();
  expect(document.activeElement).toBe(home);
  await act(async () => home.click());
  await act(async () => { await commands.onSelect(); });
  expect(one('[aria-modal="true"]')).toBeNull();
  expect(document.activeElement).toBe(home);
});

it('ignores AltGraph, composition sequences and modifiers with a claimed keydown', async () => {
  await mount();
  await act(async () => {
    const alt = new KeyboardEvent('keydown', { key: 'Alt', code: 'AltRight', bubbles: true, altKey: true });
    vi.spyOn(alt, 'getModifierState').mockImplementation((name) => name === 'AltGraph');
    input().dispatchEvent(alt);
  });
  await altUp('AltRight');
  expect(menu()).toBeNull();
  input().addEventListener('keydown', (event) => event.preventDefault(), { once: true });
  await altDown();
  await altUp();
  expect(menu()).toBeNull();
  await act(async () => { input().dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true })); });
  await key('F10');
  await altDown();
  await altUp();
  expect(menu()).toBeNull();
  await act(async () => { input().dispatchEvent(new CompositionEvent('compositionend', { bubbles: true })); });
  await key('F10');
  expect(menu()).toBeTruthy();
});
