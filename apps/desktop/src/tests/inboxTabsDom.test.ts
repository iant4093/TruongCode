// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import { getContextMenuRequest } from '../components/ContextMenu';
import { draftStorageKey, loadDrafts, saveDrafts } from '../lib/drafts';
import { loadPreferences, PREFS_STORAGE_KEY } from '../lib/preferences';
import { SESSION_STATE_STORAGE_KEY } from '../lib/sessionState';
import { TAB_SECTIONS_KEY } from '../lib/tabSections';
import { MESSAGE_ID, NOW, session, SESSION_ID_2, snapshot, userMessage } from './fixtures';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));

const first = session({ title: 'Editor' });
const second = session({ title: 'Build', id: SESSION_ID_2 });
const remote = { ...session({ title: 'Tracker', id: '33333333-3333-4333-8333-333333333333' }),
  workspace_path: '/work/remote' };
const overview = { workspace_path: '/work/demo', sessions: [remote], projects: [
  { path: remote.workspace_path, name: 'remote', session_count: 1, updated_at: remote.updated_at },
] };
const tabs = [first, second, first, remote].map((row, i) => ({ id: 'view-' + i, sessionId: row.id }));
const initial = snapshot({ session: first, sessions: [first, second],
  messages: [userMessage(MESSAGE_ID, 'Initial prompt', NOW, first.id)] });
const load = vi.fn();
const open = vi.fn();
const scroll = Element.prototype.scrollIntoView;
let host: HTMLElement;
let root: Root;
const button = () => host.querySelector<HTMLButtonElement>('.inbox-open-tabs')!;
const composer = () => host.querySelector<HTMLTextAreaElement>('.composer-input')!;
const item = (id: string) => document.querySelector<HTMLButtonElement>('[data-menu-item="' + id + '"]')!;
const click = (element: HTMLElement) => act(async () => element.click());
const key = (target: EventTarget, key: string, options: KeyboardEventInit = {}) => act(async () => {
  target.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...options }));
});
const mount = async (layout = 'inbox', openTabs = tabs, keymapOverrides = {}, drafts = {}) => {
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
    openTabs, activeTabId: tabs[0].id, interfaceLayout: layout, inboxNeedsAttentionOnly: true, keymapOverrides,
  }));
  localStorage.setItem(TAB_SECTIONS_KEY, JSON.stringify([{
    id: 'section', name: 'Current group', workspace: '/work/demo', members: [second.id], folded: true,
  }]));
  saveDrafts({ ...drafts, [draftStorageKey(first.id)]: 'My draft' });
  await act(async () => root.render(createElement(App)));
};

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  Element.prototype.scrollIntoView = vi.fn();
  localStorage.clear();
  host = document.createElement('div');
  document.body.appendChild(host);
  root = createRoot(host);
  load.mockReset().mockImplementation(async (id: string) => {
    const row = initial.sessions.find(entry => entry.id === id)!;
    return snapshot({ session: row, sessions: initial.sessions, messages: [userMessage(MESSAGE_ID, 'Prompt', NOW, id)] });
  });
  open.mockReset().mockImplementation(async ({ sessionId }: { sessionId: string }) => {
    if (sessionId === first.id) return initial;
    if (sessionId !== remote.id) throw new Error('Unexpected open');
    return snapshot({ workspace_path: remote.workspace_path, session: remote, sessions: [remote],
      messages: [userMessage(MESSAGE_ID, 'Prompt', NOW, remote.id)] });
  });
  invoke.mockReset().mockImplementation(async (name: string, args) => {
    switch (name) {
      case 'get_session_archives': return {};
      case 'bootstrap': return initial;
      case 'load_session': return load(args.sessionId);
      case 'open_session_anywhere': return open(args);
      case 'get_home_overview': return overview;
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'pending_questions': case 'pending_secret_requests': case 'list_projects': case 'list_empty_sessions':
        return [];
      default: throw new Error('Unexpected request ' + name);
    }
  });
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  Element.prototype.scrollIntoView = scroll;
  localStorage.clear();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  expect(invoke.mock.calls.filter(([name]) => ['delete_session', 'send_prompt', 'cancel_turn'].includes(name))).toEqual([]);
});

it.each(['side', 'top'])('preserves the %s layout without adding the Inbox trigger', async layout => {
  await mount(layout);
  expect(button()).toBeNull();
  expect(document.querySelector('[role=tab][data-tab-id]')).not.toBeNull();
});

it('opens by keyboard, escapes to its own trigger and switches exact duplicate views without a reload or lost draft', async () => {
  await mount();
  expect(button().parentElement?.querySelector('.new-session-item')).not.toBeNull();
  expect(button().getAttribute('aria-label')).toBe('Open tabs');
  expect(button().getAttribute('aria-expanded')).toBe('false');
  expect(document.querySelector('.session-tabs-strip,[data-tab-id]')).toBeNull();
  act(() => button().focus());
  await key(button(), 'ArrowDown', { isComposing: true });
  await key(button(), 'ArrowDown', { repeat: true });
  expect(getContextMenuRequest()).toBeNull();
  await key(button(), 'ArrowDown');
  expect(button().getAttribute('aria-expanded')).toBe('true');
  expect(document.activeElement).toBe(item('view-0'));
  expect(item('view-2').textContent).toContain('View 2 of 2 · Editor');
  expect(item('view-2').querySelector('.context-menu-shortcut')?.textContent).toBe('Ctrl+3');
  await key(item('view-0'), 'Escape');
  expect(getContextMenuRequest()).toBeNull();
  expect(document.activeElement).toBe(button());
  await click(button());
  await key(item('view-0'), 'ArrowDown');
  await key(item('view-1'), 'ArrowDown');
  expect(document.activeElement).toBe(item('view-2'));
  await click(item('view-2'));
  expect(loadPreferences().activeTabId).toBe('view-2');
  expect(composer().value).toBe('My draft');
  expect(document.activeElement).toBe(composer());
  expect(load).not.toHaveBeenCalled();
  await click(button());
  expect(item('view-2').textContent).toContain('Current · View 2 of 2');
  await click(item('view-1'));
  expect(load).toHaveBeenCalledExactlyOnceWith(second.id);
  expect(loadPreferences().activeTabId).toBe('view-1');
  await click(button());
  await click(item('view-0'));
  expect(composer().value).toBe('My draft');
});

it('uses existing tab actions and restores a closed duplicate without changing session visibility', async () => {
  await mount();
  await click(button());
  expect(item('reopen').disabled).toBe(true);
  await click(item('actions'));
  expect(getContextMenuRequest()?.label).toBe('Tab actions for Editor');
  expect(item('tab-duplicate').disabled).toBe(false);
  await key(item('tab-duplicate'), 'Escape');
  expect(document.activeElement).toBe(button());
  await click(button());
  await click(item('actions'));
  await click(item('tab-close'));
  expect(loadPreferences().openTabs.map(tab => tab.id)).toEqual(['view-1', 'view-2', 'view-3']);
  await click(button());
  expect(item('reopen').disabled).toBe(false);
  await click(item('reopen'));
  expect(loadPreferences().openTabs.map(tab => tab.id)).toEqual(tabs.map(tab => tab.id));
  expect(open).toHaveBeenCalledExactlyOnceWith({
    sessionId: first.id, expectedWorkspace: initial.workspace_path, expectedCreatedAt: first.created_at,
  });
  expect(loadPreferences().activeTabId).toBe('view-0');
  expect(composer().value).toBe('My draft');
  await click(button());
  await click(item('search'));
  expect(document.querySelector('[role=dialog]')).not.toBeNull();
  expect(button().disabled).toBe(true);
});

it('binds another project to its verified workspace and creation time', async () => {
  await mount();
  await click(button());
  expect(item('view-3').textContent).toContain('Tracker — remote');
  await click(item('view-3'));
  expect(open).toHaveBeenCalledExactlyOnceWith({
    sessionId: remote.id, expectedWorkspace: remote.workspace_path, expectedCreatedAt: remote.created_at,
  });
  expect(loadPreferences().activeTabId).toBe('view-3');
  expect(load).not.toHaveBeenCalled();
});

it('keeps stale or hidden names and handlers out of both menus even before the storage event arrives', async () => {
  await mount();
  await click(button());
  localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ hidden: [second.id] }));
  await click(item('view-1'));
  expect(load).not.toHaveBeenCalled();
  await click(button());
  expect(item('view-1').disabled).toBe(true);
  expect(item('view-1').textContent).toBe('Tab 2 unavailable');
  expect(item('view-1').title).not.toContain('Build');
  expect(item('view-2').textContent).toContain('Ctrl+3');
  await click(item('actions'));
  expect(item('tab-close').disabled).toBe(true);
  expect(item('tab-close').title).toBe('The adjacent tab is unavailable');
  expect(item('tab-duplicate').disabled).toBe(false);
  localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ archived: [first.id] }));
  await click(item('tab-duplicate'));
  expect(loadPreferences().openTabs.map(tab => tab.id)).toEqual(tabs.map(tab => tab.id));
  await click(button());
  expect(item('actions').disabled).toBe(true);
  act(() => { window.dispatchEvent(new StorageEvent('storage', { key: SESSION_STATE_STORAGE_KEY })); });
  expect(getContextMenuRequest()).toBeNull();
});

it('blocks pending switches and rejects a changed local owner before displaying it', async () => {
  let resolve!: (result: unknown) => void;
  load.mockImplementationOnce(() => new Promise(done => { resolve = done; }));
  await mount();
  await click(button());
  await click(item('view-1'));
  expect(button().disabled).toBe(true);
  await act(async () => resolve(snapshot({ sessions: initial.sessions,
    session: { ...second, title: 'Replacement chat', created_at: second.created_at + 1 } })));
  expect(host.textContent).not.toContain('Replacement chat');
  expect(loadPreferences().activeTabId).toBe('view-0');
  expect(composer().value).toBe('My draft');
  expect(button().disabled).toBe(false);
});

const active = () => loadPreferences().activeTabId;
const digit = (index: number) => key(composer(), String(index), { code: 'Digit' + index, ctrlKey: true });
const visibility = (hidden: string[], archived: string[] = []) =>
  localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ hidden, archived }));
async function palette(label: string) {
  await key(window, 'k', { ctrlKey: true, code: 'KeyK' });
  const result = Array.from(document.querySelectorAll<HTMLElement>('.palette-row-label'))
    .find(row => row.textContent === label);
  expect(result).toBeDefined();
  return result!;
}

it.each(['hidden', 'archived', 'invalid', 'missing'])(
  'keeps a %s view as a hole for fixed keys and skips it on the route to another project', async reason => {
    const openTabs = tabs.map((tab, index) => reason === 'missing' && index === 1
      ? { ...tab, sessionId: '44444444-4444-4444-8444-444444444444' } : tab);
    if (reason === 'missing') {
      // A complete empty listing keeps this out-of-range view even though
      // neither the current board nor the bounded project list can name it.
      const prior = invoke.getMockImplementation()!;
      invoke.mockImplementation((name, args) => name === 'list_empty_sessions' ? [openTabs[1].sessionId] : prior(name, args));
    }
    await mount('inbox', openTabs);
    if (reason === 'hidden') visibility([second.id]);
    if (reason === 'archived') visibility([], [second.id]);
    if (reason === 'invalid') localStorage.setItem(SESSION_STATE_STORAGE_KEY, '{');
    act(() => composer().focus());
    await digit(2);
    expect(active()).toBe('view-0');
    expect(loadPreferences().openTabs.map(tab => tab.id)).toEqual(tabs.map(tab => tab.id));
    expect(load).not.toHaveBeenCalled();
    expect(open).not.toHaveBeenCalled();
    if (reason === 'invalid') {
      await digit(3);
      expect(active()).toBe('view-0');
      visibility([second.id]);
    }
    await digit(3);
    expect(active()).toBe('view-2');
    await key(composer(), 'Tab', { ctrlKey: true, shiftKey: true });
    expect(active()).toBe('view-0');
    await key(composer(), 'Tab', { ctrlKey: true });
    expect(active()).toBe('view-2');
    expect(document.activeElement).toBe(composer());
    expect(composer().value).toBe('My draft');
    await digit(4);
    expect(active()).toBe('view-3');
    expect(open).toHaveBeenCalledExactlyOnceWith({
      sessionId: remote.id, expectedWorkspace: remote.workspace_path, expectedCreatedAt: remote.created_at,
    });
    expect(load).not.toHaveBeenCalled();
  },
);

it('rechecks visibility when the palette command runs and keeps close on the exact neighbour', async () => {
  await mount();
  const next = await palette('Next tab');
  visibility([second.id]);
  await click(next);
  expect(active()).toBe('view-2');
  await click(await palette('Previous tab'));
  expect(active()).toBe('view-0');
  const close = await palette('Close session tab');
  expect(close.closest('[aria-disabled="true"]')).not.toBeNull();
  expect(close.closest('.palette-row')?.textContent).toContain('The adjacent tab is unavailable');
  await key(document.activeElement!, 'Escape');
  await key(composer(), 'w', { ctrlKey: true, code: 'KeyW' });
  expect(active()).toBe('view-0');
  expect(loadPreferences().openTabs.map(tab => tab.id)).toEqual(tabs.map(tab => tab.id));
  expect(composer().value).toBe('My draft');
  expect(open).not.toHaveBeenCalled();
  expect(load).not.toHaveBeenCalled();
  visibility([]);
  await click(await palette('Close session tab'));
  expect(active()).toBe('view-1');
  expect(load).toHaveBeenCalledExactlyOnceWith(second.id);
});

it('keeps custom cycle bindings, explicit unbinding, and an empty but open chat', async () => {
  const prior = invoke.getMockImplementation()!;
  invoke.mockImplementation((name, args) => name === 'list_empty_sessions' ? [second.id] : prior(name, args));
  await mount('inbox', tabs, { nextTab: ['F2'], prevTab: [] });
  await key(composer(), 'Tab', { ctrlKey: true });
  await key(composer(), 'Tab', { ctrlKey: true, shiftKey: true });
  expect(active()).toBe('view-0');
  visibility([second.id]);
  await key(composer(), 'F2', { code: 'F2' });
  expect(active()).toBe('view-2');
  visibility([]);
  await digit(2);
  expect(active()).toBe('view-1');
  expect(load).toHaveBeenCalledExactlyOnceWith(second.id);
});

it('retains unresolved draft-only tabs and pending owner slots without changing the stale-tab pruning policy', async () => {
  let finish!: (ids: string[]) => void;
  const pending = new Promise<string[]>(resolve => { finish = resolve; });
  const prior = invoke.getMockImplementation()!;
  invoke.mockImplementation((name, args) => name === 'list_empty_sessions' ? pending : prior(name, args));
  const parked = { id: 'parked', sessionId: '44444444-4444-4444-8444-444444444444' };
  const absent = { id: 'gone', sessionId: '55555555-5555-4555-8555-555555555555' };
  const key = draftStorageKey(parked.sessionId);
  const ids = () => loadPreferences().openTabs.map(tab => tab.id);
  await mount('inbox', [tabs[0], parked, absent, tabs[2]], {}, { [key]: 'Unsent' });
  await digit(2);
  await digit(3);
  expect(active()).toBe('view-0');
  expect(ids()).toEqual(['view-0', 'parked', 'gone', 'view-2']);
  await digit(4);
  expect(active()).toBe('view-2');
  await act(async () => finish([]));
  expect(ids()).toEqual(['view-0', 'parked', 'view-2']);
  await digit(2);
  expect(active()).toBe('view-2');
  expect(loadDrafts()[key]).toBe('Unsent');
  expect(open).not.toHaveBeenCalled();
  expect(load).not.toHaveBeenCalled();
});

it('does not reassign a keyboard close to an unknown next slot or a foreign replacement', async () => {
  await mount('inbox', [tabs[0], tabs[3], tabs[1]]);
  visibility([remote.id]);
  await key(composer(), 'w', { ctrlKey: true, code: 'KeyW' });
  expect(active()).toBe('view-0');
  expect(open).not.toHaveBeenCalled();
  expect(load).not.toHaveBeenCalled();
  visibility([]);
  open.mockResolvedValueOnce(snapshot({ workspace_path: remote.workspace_path,
    session: { ...remote, created_at: remote.created_at + 1, title: 'Wrong chat' } }));
  await key(composer(), 'w', { ctrlKey: true, code: 'KeyW' });
  expect(open).toHaveBeenCalledExactlyOnceWith({
    sessionId: remote.id, expectedWorkspace: remote.workspace_path, expectedCreatedAt: remote.created_at,
  });
  expect(loadPreferences().openTabs.map(tab => tab.id)).toEqual(['view-0', 'view-3', 'view-1']);
  expect(host.textContent).not.toContain('Wrong chat');
  expect(active()).toBe('view-0');
  expect(composer().value).toBe('My draft');
});
