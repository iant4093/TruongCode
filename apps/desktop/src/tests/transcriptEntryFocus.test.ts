// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import { PREFS_STORAGE_KEY, type ScreenReaderPref } from '../lib/preferences';
import { MESSAGE_ID, NOW, SESSION_ID_2, session, snapshot, userMessage } from './fixtures';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));

const primary = session({ title: 'Alpha' });
const second = session({ id: SESSION_ID_2, title: 'Beta' });
const page = (row: typeof primary) => snapshot({
  session: row, sessions: [primary, second], messages: [userMessage(MESSAGE_ID, 'Private content', NOW, row.id)],
});
let finish: () => void;
let root: Root;
let host: HTMLElement;
const one = (query: string) => document.querySelector<HTMLElement>(query)!;
const heading = () => one('[data-session-heading]');
const input = () => one('.composer-input') as HTMLTextAreaElement;
const press = (key: string, options: KeyboardEventInit = {}) => act(async () => {
  document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', { key, cancelable: true, bubbles: true, ...options }));
});

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  localStorage.clear();
  host = document.createElement('div');
  document.body.appendChild(host);
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  localStorage.clear();
  expect(invoke.mock.calls.filter(([cmd]) => ['send_prompt', 'cancel_turn', 'new_session'].includes(cmd))).toEqual([]);
});

async function mount(screenReader: ScreenReaderPref, system: boolean | Promise<boolean>, top = false,
  keymapOverrides?: Record<string, string[]>) {
  const openTabs = [primary, second].map((row) => ({ id: row.title, sessionId: row.id }));
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
    openTabs, activeTabId: primary.title, screenReader, interfaceLayout: top ? 'top' : 'side', keymapOverrides,
  }));
  invoke.mockReset().mockImplementation(async (cmd: string) => {
    switch (cmd) {
      case 'get_session_archives': return {};
      case 'bootstrap': return page(primary);
      case 'screen_reader_active': return system;
      case 'load_session': return new Promise((resolve) => { finish = () => resolve(page(second)); });
      case 'get_home_overview': return { workspace_path: '/work/demo', projects: [], sessions: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_projects': case 'list_empty_sessions': case 'pending_questions': case 'pending_secret_requests': return [];
      default: throw new Error('Unexpected command ' + cmd);
    }
  });
  await act(async () => root.render(createElement(App)));
  await act(async () => input().focus());
}

async function switchTab() {
  await press('2', { code: 'Digit2', ctrlKey: true });
  expect(invoke).toHaveBeenCalledWith('load_session', expect.objectContaining({ sessionId: second.id }));
}

async function showQuery() {
  await press('f', { code: 'KeyF', ctrlKey: true });
  const query = one('.session-find-bar .find-input') as HTMLInputElement;
  expect(document.activeElement).toBe(query);
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(query, 'missing');
    query.dispatchEvent(new Event('input', { bubbles: true }));
    query.setSelectionRange(1, 5, 'backward');
  });
  return query;
}

it('moves from Find to the current draft once and retains both selections and transcript position', async () => {
  await mount('on', false);
  const draft = input();
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(draft, 'Retained prompt');
    draft.dispatchEvent(new Event('input', { bubbles: true }));
    draft.setSelectionRange(2, 6, 'backward');
  });
  const query = await showQuery();
  const log = one('.workbench-scroll');
  log.scrollTop = 137;
  await press('l', { ctrlKey: true, code: 'KeyL', repeat: true });
  expect(document.activeElement).toBe(query);
  await act(async () => { query.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true })); });
  await press('l', { ctrlKey: true, code: 'KeyL' });
  await press('F6');
  expect(document.activeElement).toBe(query);
  await act(async () => { query.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true })); });
  await press('д', { ctrlKey: true, code: 'KeyL' });
  expect(document.activeElement).toBe(draft);
  await press('l', { ctrlKey: true, code: 'KeyL', repeat: true });
  expect([draft.value, draft.selectionStart, draft.selectionEnd, draft.selectionDirection])
    .toEqual(['Retained prompt', 2, 6, 'backward']);
  expect([query.value, query.selectionStart, query.selectionEnd, query.selectionDirection])
    .toEqual(['missing', 1, 5, 'backward']);
  expect(log.scrollTop).toBe(137);
});

it('visits Find as a region, preserving the query and avoiding prompts during a pending switch', async () => {
  await mount('on', false, true);
  const query = await showQuery();
  const log = one('.workbench-scroll');
  expect(one('.session-find-bar').getAttribute('aria-keyshortcuts')).toBe('F6 Shift+F6');
  await press('F6', { shiftKey: true });
  expect(document.activeElement).toBe(heading());
  for (const target of [query, log, input(), heading(), query]) {
    await press('F6');
    expect(document.activeElement).toBe(target);
  }
  expect(query.value).toBe('missing');
  await act(async () => input().focus());
  await switchTab();
  expect(query.isConnected).toBe(true);
  await act(async () => query.focus());
  await press('l', { ctrlKey: true, code: 'KeyL' });
  await press('F6');
  expect(document.activeElement).toBe(query);
  await act(async () => finish());
  expect(query.isConnected).toBe(false);
  expect(input().value).toBe('');
});

it.each(['F8', 'F6', ''])('respects a user-assigned or disabled prompt key in Find (%s)', async binding => {
  await mount('off', false, false, { focusComposer: binding ? [binding] : [] });
  const query = await showQuery();
  await press('l', { ctrlKey: true, code: 'KeyL' });
  expect(document.activeElement).toBe(query);
  if (binding) {
    await press(binding, { code: binding });
    expect(document.activeElement).toBe(input());
  }
  expect(one('.session-find-bar').getAttribute('aria-keyshortcuts'))
    .toBe(binding === 'F6' ? 'Shift+F6' : 'F6 Shift+F6');
  expect(query.value).toBe('missing');
});

it.each([['auto', true, true], ['on', false, false]] as const)(
  'enters the new chat at the heading with %s speech and keeps explicit focus available', async (mode, system, top) => {
    await mount(mode, system, top);
    await switchTab();
    await act(async () => finish());
    expect(document.activeElement).toBe(heading());
    expect(heading().textContent).toBe('Beta');
    expect(heading().getAttribute('role')).toBe('heading');
    expect(heading().getAttribute('aria-level')).toBe('1');
    expect(heading().tabIndex).toBe(-1);
    await press('h');
    expect(input().value).toBe('');
    await press('F6');
    expect(document.activeElement).toBe(one('.workbench-scroll'));
    await press('F6', { shiftKey: true });
    expect(document.activeElement).toBe(heading());
    await press('l', { code: 'KeyL', ctrlKey: true });
    expect(document.activeElement).toBe(input());
  },
);

it('does not replay a previous explicit edit when reselecting the same tab from Settings', async () => {
  await mount('on', false);
  await press('l', { code: 'KeyL', ctrlKey: true });
  expect(document.activeElement).toBe(input());
  await press(',', { code: 'Comma', ctrlKey: true });
  await act(async () => { await vi.dynamicImportSettled(); });
  expect(one('.settings-back-link')).toBeTruthy();
  await press('1', { code: 'Digit1', ctrlKey: true });
  expect(heading().textContent).toBe('Alpha');
  expect(document.activeElement).toBe(heading());
  expect(invoke.mock.calls.some(([cmd]) => cmd === 'load_session')).toBe(false);
});

it('consults a fresh reader report received during the navigation', async () => {
  let report!: (active: boolean) => void;
  await mount('auto', new Promise((resolve) => { report = resolve; }));
  await switchTab();
  await act(async () => report(true));
  await act(async () => finish());
  expect(document.activeElement).toBe(heading());
});

it('leaves a later focus choice in place and keeps the heading out of ordinary Tab order', async () => {
  await mount('on', false);
  await switchTab();
  const tab = one('[role="tab"][data-tab-id="Alpha"]');
  await act(async () => tab.focus());
  await act(async () => finish());
  expect(document.activeElement).toBe(tab);
  expect(heading().tabIndex).toBe(-1);
});

it.each([['auto', false], ['off', true]] as const)(
  'preserves ordinary keyboard focus with %s voice setting', async (mode, system) => {
    await mount(mode, system);
    await press('F6');
    expect(document.activeElement).toBe(heading());
    await act(async () => input().focus());
    await switchTab();
    await act(async () => finish());
    expect(document.activeElement).toBe(input());
    expect(heading().textContent).toBe('Beta');
  },
);
