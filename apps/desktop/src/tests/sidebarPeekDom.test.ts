// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import { hideContextMenu } from '../components/ContextMenu';
import type { AgentEvent } from '../contract';
import { draftStorageKey, saveDrafts } from '../lib/drafts';
import { PREFS_STORAGE_KEY } from '../lib/preferences';
import { SESSION_STATE_STORAGE_KEY } from '../lib/sessionState';
import { saveCollapsedGroups, SIDEBAR_COLLAPSED_STORAGE_KEY } from '../lib/sidebarCollapse';
import { saveSidebarWidth, SIDEBAR_WIDTH_STORAGE_KEY } from '../lib/sidebarLayout';
import { MESSAGE_ID, NOW, SESSION_ID, SESSION_ID_2, session, snapshot, userMessage } from './fixtures';

const host = vi.hoisted(() => ({
  invoke: vi.fn(), receive: null as ((e: { payload: AgentEvent }) => void) | null,
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: host.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, receive: typeof host.receive) => {
    if (name === 'agent-event') host.receive = receive;
    return () => { if (receive === host.receive) host.receive = null; };
  },
}));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));
vi.mock('../components/BrowserPanel', () => ({
  BrowserPanel: ({ open, active }: { open: boolean; active: boolean }) =>
    open ? createElement('div', { 'data-browser-active': String(active) }) : null,
}));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const chats = [session({ title: 'Alpha' }), session({ id: SESSION_ID_2, title: 'Beta' })];
let container: HTMLDivElement;
let root: Root;
const element = <T extends HTMLElement = HTMLElement>(query: string) => {
  const match = document.querySelector<T>(query);
  if (!match) throw new Error('Missing ' + query);
  return match;
};
const rail = () => element('.sidebar-rail');
const trigger = () => element<HTMLButtonElement>('[data-sidebar-preview-trigger]');
const preview = () => document.querySelector<HTMLElement>('[data-sidebar-preview]');
const composer = () => element<HTMLTextAreaElement>('textarea');
const row = (id: string) => element('.session-row[data-session-id="' + id + '"]');
const advance = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
const click = (target: HTMLElement) => act(async () => target.click());
const escape = () => act(async () => {
  document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', {
    key: 'Escape', bubbles: true, cancelable: true,
  }));
});
const motion = (x: number, y = 175, target: Element = rail(), type = 'mouse', buttons = 0) =>
  act(async () => {
    target.dispatchEvent(Object.assign(new MouseEvent('pointermove', {
      bubbles: true, clientX: x, clientY: y, buttons,
    }), { pointerType: type, pointerId: 1, isPrimary: true }));
  });
const blur = () => act(async () => { window.dispatchEvent(new Event('blur')); });
const noSideEffects = () => expect(host.invoke.mock.calls.filter(([name]) => [
  'send_prompt', 'cancel_turn', 'stop_turn', 'stop_session_turn', 'new_session',
  'load_session', 'open_session_anywhere', 'respond_permission',
].includes(name))).toEqual([]);

beforeEach(() => {
  host.invoke.mockReset();
  localStorage.clear();
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
});
afterEach(() => {
  act(() => { hideContextMenu(); root.unmount(); });
  container.remove();
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  localStorage.clear();
});

async function mount(layout = 'side', busy = false, running: string[] = busy ? [SESSION_ID] : []) {
  const display = (index: number) => snapshot({
    session: chats[index]!, sessions: chats, busy, running_session_id: running[0] ?? null,
    running_session_ids: [...running],
    messages: [userMessage(MESSAGE_ID, 'Keep this thread', NOW, chats[index]!.id)],
  });
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
    interfaceLayout: layout, sidebarVisible: false, activeTabId: 'Alpha',
    openTabs: chats.map(({ id, title }) => ({ id: title, sessionId: id })),
  }));
  saveDrafts({ [draftStorageKey(SESSION_ID)]: 'Keep this draft' });
  host.invoke.mockImplementation(async (command: string) => {
    switch (command) {
      case 'bootstrap': return display(0);
      case 'load_session': return display(1);
      case 'get_home_overview': return { workspace_path: '/work/demo', projects: [], sessions: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_projects': case 'list_empty_sessions':
      case 'pending_questions': case 'pending_secret_requests': return [];
      default: throw new Error('Unexpected native command ' + command);
    }
  });
  await act(async () => root.render(createElement(App)));
}

it('requires sustained mouse hover on the physical edge below the titlebar and preserves the composer', async () => {
  saveSidebarWidth(260);
  saveCollapsedGroups({ projects: ['/work/demo'], inbox: [] });
  const keys = [SIDEBAR_COLLAPSED_STORAGE_KEY, SIDEBAR_WIDTH_STORAGE_KEY];
  const before = keys.map((key) => localStorage.getItem(key));
  await mount();
  const text = composer();
  act(() => { text.focus(); text.setSelectionRange(2, 8); });
  await motion(4, 51);
  await advance(120);
  await motion(4, 180, rail(), 'mouse', 1);
  await advance(120);
  await motion(4, 180, rail(), 'touch');
  await advance(120);
  await motion(6);
  await advance(120);
  expect(preview()).toBeNull();
  await motion(3);
  await advance(79);
  expect(preview()).toBeNull();
  await motion(7);
  await advance(10);
  expect(preview()).toBeNull();
  await motion(0);
  await advance(80);
  expect(preview()?.style.width).toBe('260px');
  expect(container.querySelector('.sidebar-resizer')).toBeNull();
  expect(container.querySelector('.sidebar-collapsed .sidebar-rail')).toBe(rail());
  expect(container.querySelectorAll('[aria-label="Home"]')).toHaveLength(1);
  expect(document.activeElement).toBe(text);
  await motion(805, 205, text);
  await advance(100);
  expect(preview()).not.toBeNull();
  await motion(138, 200, preview()!);
  await advance(100);
  expect(preview()).not.toBeNull();
  await motion(805, 205, text);
  await advance(140);
  expect(preview()).toBeNull();
  expect([text.value, text.selectionStart, text.selectionEnd]).toEqual(['Keep this draft', 2, 8]);
  expect(keys.map((key) => localStorage.getItem(key))).toEqual(before);
  noSideEffects();
});

it('keeps menus and keyboard focus in the preview, then consumes Escape before stopping a turn', async () => {
  await mount('side', true);
  await click(trigger());
  expect(trigger().getAttribute('aria-expanded')).toBe('true');
  expect(trigger().getAttribute('aria-controls')).toBe(preview()?.id);
  expect(preview()?.contains(document.activeElement)).toBe(true);
  const button = row(SESSION_ID_2);
  await act(async () => {
    button.focus();
    button.dispatchEvent(new KeyboardEvent('keydown', { key: 'ContextMenu', bubbles: true, cancelable: true }));
  });
  const menu = element('[role=menu]');
  await motion(840, 250, menu);
  await advance(200);
  expect(menu.isConnected).toBe(true);
  await escape();
  expect(menu.isConnected).toBe(false);
  expect(document.activeElement).toBe(button);
  await motion(840, 250, composer());
  await advance(200);
  expect(preview()).not.toBeNull();
  await escape();
  expect(preview()).toBeNull();
  expect(document.activeElement).toBe(trigger());
  expect(trigger().getAttribute('aria-expanded')).toBe('false');
  noSideEffects();
});

it('obscures the native browser only during preview, leaves the dock open and still allows persistent expansion', async () => {
  await mount();
  await click(element('[data-browser-toggle]'));
  const active = () => element('[data-browser-active]').dataset.browserActive;
  expect(active()).toBe('true');
  await click(trigger());
  expect(active()).toBe('false');
  await click(element('[aria-label="Close sidebar preview"]'));
  expect(active()).toBe('true');
  await click(trigger());
  await click(element('[aria-label="Show sidebar"]'));
  expect(preview()).toBeNull();
  expect(container.querySelector('.sidebar-rail')).toBeNull();
  expect(element('.sidebar-resizer')).toBeTruthy();
  expect(active()).toBe('true');
  noSideEffects();
});

it('cancels hover and open menus on blur and yields to permissions without reopening', async () => {
  await mount();
  await motion(2);
  await blur();
  await advance(100);
  expect(preview()).toBeNull();
  await click(trigger());
  await click(element('.sidebar-project-switcher'));
  expect(element('[role=menu]')).toBeTruthy();
  await blur();
  expect(preview()).toBeNull();
  expect(document.querySelector('[role=menu]')).toBeNull();
  await click(trigger());
  expect(preview()).not.toBeNull();
  await act(async () => host.receive!({ payload: { type: 'permission_requested', request: {
    id: 'review', session_id: SESSION_ID, action: 'read', target: 'Confirm',
  } } }));
  expect(preview()).toBeNull();
  expect(element('[role=alertdialog] .permission-target').textContent).toBe('Confirm');
  expect(trigger().disabled).toBe(true);
  await motion(1);
  await advance(200);
  expect(preview()).toBeNull();
  noSideEffects();
});

it('preserves the selected chat action and closes the temporary panel after navigation', async () => {
  await mount();
  await click(trigger());
  await click(row(SESSION_ID_2));
  expect(preview()).toBeNull();
  expect(trigger().getAttribute('aria-expanded')).toBe('false');
  expect(element('[role=tab][data-tab-id=Beta]').getAttribute('aria-selected')).toBe('true');
  expect(host.invoke.mock.calls.filter(([command]) => command === 'load_session')).toHaveLength(1);
});

it.each(['top', 'inbox'])('never offers rail preview with %s layout', async (layout) => {
  await mount(layout);
  expect(document.querySelector('[data-sidebar-preview-trigger]')).toBeNull();
  expect(preview()).toBeNull();
});

it('honors the Windows border and header and cancels pending hover on a drag or press', async () => {
  await mount();
  const frame = element('.studio-shell');
  vi.spyOn(rail(), 'getBoundingClientRect').mockReturnValue(new DOMRect(1, 33, 52, 780));
  await motion(0, 80, frame);
  await advance(90);
  expect(preview()).toBeNull();
  frame.setAttribute('data-tab-dragging', 'move');
  await motion(0, 160, frame);
  await advance(90);
  expect(preview()).toBeNull();
  frame.removeAttribute('data-tab-dragging');
  await motion(0, 160, frame);
  act(() => { frame.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true })); });
  await advance(90);
  expect(preview()).toBeNull();
  await motion(0, 160, frame);
  await advance(90);
  expect(preview()).not.toBeNull();
  const press = new MouseEvent('pointerdown', { bubbles: true, cancelable: true });
  await act(async () => { composer().dispatchEvent(press); });
  expect(preview()).toBeNull();
  expect(press.defaultPrevented).toBe(false);
  noSideEffects();
});

it('returns from the already selected chat without a reload or layout change', async () => {
  await mount();
  await click(trigger());
  await click(row(SESSION_ID));
  expect(preview()).toBeNull();
  expect(trigger().getAttribute('aria-expanded')).toBe('false');
  expect(composer().value).toBe('Keep this draft');
  noSideEffects();
});

const show = () => element<HTMLButtonElement>('[aria-label="Show sidebar"]');
const marks = () => document.querySelectorAll<HTMLElement>('[data-sidebar-activity]');
const hasActivity = (mark: 'unread' | 'failed') => {
  expect(marks()).toHaveLength(1);
  expect(marks()[0]?.dataset.sidebarActivity).toBe(mark);
  expect(marks()[0]?.getAttribute('aria-hidden')).toBe('true');
  expect(show().getAttribute('aria-description')).toBe(mark === 'unread' ? 'Unread chat' : 'Unread chat with a failed turn');
  expect(show().outerHTML).not.toMatch(/Alpha|Beta|Keep this|11111111|22222222|work\/demo/);
};

it('keeps one generic unread signal on the collapsed toggle and clears it on opening the chat', async () => {
  localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ unread: [SESSION_ID, SESSION_ID_2] }));
  await mount();
  hasActivity('unread');
  const shortcut = show().getAttribute('aria-keyshortcuts');
  expect(shortcut).toBeTruthy();
  await click(trigger());
  expect(marks()).toHaveLength(0);
  expect(show().getAttribute('aria-description')).toBeNull();
  await escape();
  hasActivity('unread');
  expect(show().getAttribute('aria-keyshortcuts')).toBe(shortcut);
  noSideEffects();
  await click(trigger());
  await click(row(SESSION_ID_2));
  expect(marks()).toHaveLength(0);
  expect(show().getAttribute('aria-description')).toBeNull();
});

it('reports a verified background failure without persisting details or consuming the show action', async () => {
  const running = [SESSION_ID_2];
  await mount('side', false, running);
  expect(marks()).toHaveLength(0);
  running.pop();
  await act(async () => host.receive!({ payload: {
    type: 'turn_finished', session_id: SESSION_ID_2, reason: 'error', steps: 1,
  } }));
  hasActivity('failed');
  expect(localStorage.getItem(SESSION_STATE_STORAGE_KEY)).not.toContain('failed');
  await click(show());
  expect(marks()).toHaveLength(0);
  expect(element('.sidebar-resizer')).toBeTruthy();
  expect(composer().value).toBe('Keep this draft');
  noSideEffects();
});

it.each(['muted', 'archived', 'hidden'])('does not expose %s unread chats on the rail', async (flag) => {
  localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({
    unread: [SESSION_ID, SESSION_ID_2], [flag]: [SESSION_ID_2],
  }));
  await mount();
  expect(marks()).toHaveLength(0);
  expect(show().getAttribute('aria-description')).toBeNull();
  noSideEffects();
});
