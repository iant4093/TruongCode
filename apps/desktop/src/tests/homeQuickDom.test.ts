// @vitest-environment jsdom
import { act, createElement, type ComponentProps } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { App } from '../App';
import { effectiveKeymap } from '../lib/keymap';
import { HomeView } from '../components/HomeView';
import { QUICK_TITLE_LIMIT } from '../lib/homeQuick';
import { loadPreferences } from '../lib/preferences';
import { session, snapshot, userMessage, NOW, MESSAGE_ID } from './fixtures';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const here = 'C:/work/app';
const away = 'D:/work/app';
const projects = [here, away].map((path) => ({ path, name: 'app', session_count: 10, updated_at: NOW }));
const rows = Array.from({ length: 14 }, (_, i) => ({
  ...session({ id: String(10000000 + i) + '-1111-4111-8111-111111111111', title: 'Topic ' + i, updated_at: NOW - i }),
  workspace_path: i === 0 ? here : away,
}));
const first = rows[0]!;
const other = rows[1]!;
const overview = { workspace_path: here, projects, sessions: rows };
const board = { workspacePath: here, sessions: [first], activeSession: first };
const input = () => document.querySelector<HTMLInputElement>('.home-search-input')!;
const choices = () => [...document.querySelectorAll<HTMLButtonElement>('button.home-quick-row')];
const list = () => document.querySelector<HTMLElement>('.home-quick');
const active = () => document.getElementById(input().getAttribute('aria-activedescendant') ?? '');
const full = vi.fn();
const pick = vi.fn();
const background = vi.fn();
const render = (extra?: Partial<ComponentProps<typeof HomeView>>) => act(async () => root.render(
  createElement(HomeView, {
    overview, quickBoard: board, currentWorkspacePath: here, loading: false, error: null, pendingSessionId: null,
    projectDisabled: false, newSessionShortcut: '', onCreateSession: vi.fn(), onImportSession: vi.fn(),
    onOpenFolder: vi.fn(), onOpenProject: vi.fn(), onOpenSession: vi.fn(), onSearch: full,
    onPickTitle: pick, onBackground: background, onRetry: vi.fn(), ...extra,
  }),
));
function key(name: string, init?: KeyboardEventInit, el: EventTarget = input()) {
  const event = new KeyboardEvent('keydown', { key: name, ...init, bubbles: true, cancelable: true });
  act(() => { el.dispatchEvent(event); });
  return event.defaultPrevented;
}
const type = (text: string) => act(async () => {
  const field = input();
  field.focus();
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set?.call(field, text);
  field.dispatchEvent(new Event('input', { bubbles: true }));
});
const compose = (type: string) => act(() => {
  input().dispatchEvent(new CompositionEvent(type, { bubbles: true }));
});

let host: HTMLDivElement;
let root: Root;
beforeEach(() => {
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  localStorage.clear();
  vi.clearAllMocks();
  invoke.mockReset();
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  localStorage.clear();
  vi.unstubAllGlobals();
  expect(invoke.mock.calls.filter(([command]) => ['search_sessions', 'load_session', 'send_prompt', 'new_session']
    .includes(command))).toEqual([]);
});

describe('Home title matches', () => {
  const browse = () => [...host.querySelectorAll('button')].find(row => row.textContent === 'View all sessions');

  it('offers the rest of a capped group via End without submitting a title or opening a chat', async () => {
    await render();
    expect(host.querySelectorAll('.session-result-row')).toHaveLength(8);
    input().focus();
    expect(key('ArrowDown')).toBe(true);
    expect(key('End', {}, document.activeElement!)).toBe(true);
    expect(document.activeElement).toBe(browse());
    act(() => browse()!.click());
    expect(full.mock.calls).toEqual([['']]);
    expect(pick).not.toHaveBeenCalled();
    await render({ overview: { ...overview, sessions: [first] } });
    expect(browse()).toBeUndefined();
    await render({ overview: { ...overview, sessions: [first] }, archivedIds: [first.id] });
    expect(host.querySelector('.home-empty')?.textContent).toBe('All sessions archived.');
    expect(browse()).toBeDefined();
  });

  it('offers Search when filters empty a capped page without claiming the whole history was archived', async () => {
    const capped = { ...overview, projects: [{ ...projects[0]!, session_count: 201 }] };
    await render({ overview: capped, archivedIds: rows.map(row => row.id) });
    expect(host.querySelector('.home-empty')?.textContent).toContain('Older sessions');
    expect(host.textContent).not.toContain('All sessions archived');
    expect(host.textContent).not.toContain(first.title);
    input().focus();
    expect(key('ArrowDown')).toBe(true);
    expect(document.activeElement).toBe(browse());
    await render({ overview: { ...capped, sessions: [] }, loading: true });
    expect(browse()?.disabled).toBe(true);
    act(() => browse()!.click());
    expect(full).not.toHaveBeenCalled();
    expect(invoke).not.toHaveBeenCalled();
  });

  it('finds an alias without matching a replaced name, keeping focus and the actual row owner', async () => {
    const named = { ...overview, projects: projects.map(p => ({ ...p, name: p.path === away ? 'Private name' : 'Local' })) };
    const aliases = new Map([[away, '雪 Café'], ['/absent', '雪 Café']]);
    await render({ overview: named, projectNames: aliases, hiddenIds: [rows[2]!.id], archivedIds: [rows[3]!.id],
      pendingDeletedIds: [rows[4]!.id], pinnedIds: [rows[12]!.id] });
    await type('Private name');
    expect(choices()).toHaveLength(0);
    await type('雪 CAFE');
    expect(choices().map(row => row.firstElementChild!.textContent)).toEqual(
      [12, 1, 5, 6, 7, 8, 9, 10].map(i => 'Topic ' + i));
    expect(input().getAttribute('aria-description')).toContain('project');
    expect(choices()[0]!.textContent).toContain('雪 Café');
    expect(invoke).not.toHaveBeenCalled();
    expect(key('ArrowDown')).toBe(true);
    expect(active()).toBe(choices()[0]);
    await render({ overview: named, projectNames: new Map([[away, 'Renamed']]) });
    expect(active()).toBeNull();
    expect(choices()).toHaveLength(0);
    expect(document.activeElement).toBe(input());
    await type('renamed');
    expect(key('ArrowDown')).toBe(true);
    expect(key('Enter')).toBe(true);
    expect(pick).toHaveBeenCalledExactlyOnceWith(other);
    expect(full).not.toHaveBeenCalled();
    expect(background).not.toHaveBeenCalled();
  });

  it('preserves distinct duplicate project names without turning their paths into matches', async () => {
    await render();
    await type('work');
    expect(choices()).toHaveLength(0);
    await type('APP');
    expect(choices()[0]!.textContent).toContain(here);
    expect(choices()[1]!.textContent).toContain(away);
    expect(choices()).toHaveLength(QUICK_TITLE_LIMIT);
    const selected = choices()[1]!;
    const down = new MouseEvent('mousedown', { bubbles: true, cancelable: true });
    act(() => { selected.dispatchEvent(down); });
    expect(down.defaultPrevented).toBe(true);
    act(() => { selected.dispatchEvent(new MouseEvent('auxclick', { bubbles: true, button: 1 })); });
    expect(background).toHaveBeenCalledExactlyOnceWith(other, selected);
    expect(document.activeElement).toBe(input());
    input().value = 'outdated';
    act(() => selected.click());
    expect(pick).not.toHaveBeenCalled();
    expect(full).not.toHaveBeenCalled();
  });

  it('checks visibility and ownership before matching a project, including while a menu is open', async () => {
    const mixed = [first, first, { ...other, parent_id: first.id }, rows[2]!, rows[3]!, rows[4]!, rows[5]!];
    await render({ overview: { ...overview, sessions: mixed }, hiddenIds: [rows[2]!.id],
      archivedIds: [rows[3]!.id], pendingDeletedIds: [rows[4]!.id] });
    await type('app');
    expect(choices()).toHaveLength(1);
    const menu = document.createElement('div');
    menu.setAttribute('role', 'menu');
    document.body.append(menu);
    try {
      expect(key('ArrowDown')).toBe(false);
      act(() => choices()[0]!.click());
      expect(pick).not.toHaveBeenCalled();
    } finally {
      menu.remove();
    }
    act(() => choices()[0]!.click());
    expect(pick).toHaveBeenCalledExactlyOnceWith(rows[5]);
  });

  it('navigates only focused title matches with Mac aliases and never submits the query or opens a chat', async () => {
    await render({ pickerKeymap: effectiveKeymap({}, true) });
    await type('Topic');
    input().setSelectionRange(1, 4, 'backward');
    expect(key('n', { ctrlKey: true })).toBe(true);
    expect(active()).toBe(choices()[0]);
    expect(key('p', { ctrlKey: true })).toBe(true);
    expect(active()).toBe(choices().at(-1));
    expect(key('N', { ctrlKey: true, shiftKey: true })).toBe(false);
    expect([input().selectionStart, input().selectionEnd, input().selectionDirection]).toEqual([1, 4, 'backward']);
    await render({ pickerKeymap: effectiveKeymap({ quickOpen: ['Ctrl+N'] }, true) });
    expect(input().getAttribute('aria-keyshortcuts')).toBe('ArrowDown ArrowUp Control+P');
    expect(key('n', { ctrlKey: true })).toBe(false);
    await type('absent');
    expect(key('p', { ctrlKey: true })).toBe(false);
    expect(active()).toBeNull();
    await render({ pickerKeymap: effectiveKeymap({}, false) });
    await type('Topic');
    expect(key('n', { ctrlKey: true })).toBe(false);
    expect(active()).toBeNull();
    expect(full).not.toHaveBeenCalled();
    expect(pick).not.toHaveBeenCalled();
    expect(background).not.toHaveBeenCalled();
  });

  it('resolves full copied IDs and mention tokens without searching transcript bodies, respecting visibility', async () => {
    await render({ hiddenIds: [rows[2]!.id], archivedIds: [rows[3]!.id], pendingDeletedIds: [rows[4]!.id] });
    for (const text of [other.id.slice(0, -1), rows[2]!.id, '@session:' + rows[3]!.id, rows[4]!.id]) {
      await type(text);
      expect(choices()).toHaveLength(0);
    }
    await type(other.id);
    expect(choices()).toHaveLength(1);
    expect(active()).toBeNull();
    expect(key('Enter')).toBe(false);
    await type('@session:' + other.id);
    expect(key('ArrowDown')).toBe(true);
    expect(active()?.textContent).toContain(other.title);
    expect(key('Enter')).toBe(true);
    expect(pick).toHaveBeenCalledWith(other);
    expect(invoke).not.toHaveBeenCalled();
    await type(first.id);
    await render({ quickBoard: { ...board, sessions: [first, first] } });
    expect(choices()).toHaveLength(0);
  });

  it('shows bounded visible roots and distinct project paths, keeping Enter for global Search until a pick', async () => {
    const excluded = { archivedIds: [rows[2]!.id], hiddenIds: [rows[3]!.id], pendingDeletedIds: [rows[4]!.id] };
    const worker = { ...rows[5]!, parent_id: other.id };
    const mixed = [...rows.slice(0, 5), worker, ...rows.slice(6)];
    await render({ ...excluded, overview: { ...overview, sessions: mixed }, pinnedIds: [rows[13]!.id] });
    await type('TOPIC');
    expect(input().getAttribute('role')).toBe('combobox');
    expect(input().getAttribute('aria-expanded')).toBe('true');
    expect(input().getAttribute('aria-controls')).toBe(list()!.id);
    expect(choices()).toHaveLength(QUICK_TITLE_LIMIT);
    expect(choices().map((row) => row.firstElementChild!.textContent)).toEqual(
      [13, 0, 1, 6, 7, 8, 9, 10].map((i) => 'Topic ' + i));
    expect(choices()[0]!.textContent).toContain(away);
    expect(choices()[1]!.textContent).toContain(here);
    expect(active()).toBeNull();
    expect(key('Enter')).toBe(false);
    act(() => { input().form!.requestSubmit(); });
    expect(full).toHaveBeenCalledWith('TOPIC');
    input().setSelectionRange(1, 4, 'backward');
    expect(key('ArrowUp')).toBe(true);
    expect(active()).toBe(choices().at(-1));
    expect(key('ArrowDown')).toBe(true);
    expect(active()).toBe(choices()[0]);
    expect(key('ArrowDown')).toBe(true);
    expect(key('Enter')).toBe(true);
    expect(pick).toHaveBeenCalledWith(first);
    expect(full).toHaveBeenCalledTimes(1);
    expect(document.activeElement).toBe(input());
    expect([input().selectionStart, input().selectionEnd, input().selectionDirection]).toEqual([1, 4, 'backward']);
  });

  it('keeps IME, modifiers and menus in control, then dismisses on Escape, outside pointer, blur or Tab', async () => {
    await render();
    await type('Topic');
    compose('compositionstart');
    expect(list()).toBeNull();
    expect(key('ArrowDown')).toBe(false);
    expect(key('Escape')).toBe(false);
    act(() => { input().form!.requestSubmit(); });
    expect(full).not.toHaveBeenCalled();
    compose('compositionend');
    expect(list()).not.toBeNull();
    for (const init of [{ isComposing: true }, { keyCode: 229 }, { altKey: true }, { shiftKey: true }]) {
      expect(key('ArrowDown', init)).toBe(false);
    }
    const menu = document.createElement('div');
    menu.setAttribute('role', 'menu');
    document.body.append(menu);
    try {
      expect(key('ArrowDown')).toBe(false);
    } finally {
      menu.remove();
    }
    expect(active()).toBeNull();
    expect(key('Tab')).toBe(false);
    act(() => input().blur());
    expect(list()).toBeNull();
    act(() => input().focus());
    expect(list()).not.toBeNull();
    act(() => { document.body.dispatchEvent(new Event('pointerdown', { bubbles: true })); });
    expect(list()).toBeNull();
    act(() => input().click());
    expect(key('Escape')).toBe(true);
    expect(input().value).toBe('');
    expect(list()).toBeNull();
    expect(pick).not.toHaveBeenCalled();
  });

  it('preserves the Home search range when a menu returns focus during a held Escape', async () => {
    await render();
    await type('Topic');
    const field = input();
    act(() => field.blur());
    expect(list()).toBeNull();
    act(() => { field.focus(); field.setSelectionRange(1, 4, 'backward'); });
    for (const flags of [{ repeat: true }, { shiftKey: true }, { altKey: true }, { ctrlKey: true }, { metaKey: true }]) {
      expect(key('Escape', flags)).toBe(true);
      expect(document.activeElement).toBe(field);
      expect([field.value, field.selectionStart, field.selectionEnd, field.selectionDirection])
        .toEqual(['Topic', 1, 4, 'backward']);
      expect(list()).not.toBeNull();
    }
    expect(key('ArrowDown')).toBe(true);
    expect(active()).toBe(choices()[0]);
    field.dispatchEvent(new KeyboardEvent('keyup', { key: 'Escape', bubbles: true }));
    expect(key('Escape')).toBe(true);
    expect(field.value).toBe('');
    expect(list()).toBeNull();
    expect(document.activeElement).toBe(field);
    expect(pick).not.toHaveBeenCalled();
    expect(full).not.toHaveBeenCalled();
  });

  it('abandons the active descendant when visibility, exact ownership or the query changes', async () => {
    await render();
    await type('Topic');
    key('ArrowDown');
    expect(active()).toBe(choices()[0]);
    expect(key('Home')).toBe(false);
    expect(active()).toBeNull();
    key('ArrowDown');
    await render({ hiddenIds: [first.id] });
    expect(active()).toBeNull();
    expect(key('Enter')).toBe(false);
    await render({ quickBoard: { ...board, sessions: [], activeSession: null } });
    expect(choices()[0]!.textContent).toContain('Topic 1');
    await render({ overview: { ...overview, sessions: [first, first, { ...other, workspace_path: '/unknown' }] } });
    expect(choices()).toHaveLength(0);
    await render({ quickBoard: { ...board, workspacePath: away } });
    expect(choices()).toHaveLength(0);
    await render();
    key('ArrowDown');
    await type('new');
    expect(active()).toBeNull();
    expect(pick).not.toHaveBeenCalled();
  });

  it('checks older local pins at display and activation without fetching history or resolving IDs', async () => {
    const saved = { ...first, title: 'Older local pin', created_at: NOW - 600_000, updated_at: NOW - 500_000 };
    const activeSession = { ...first, id: 'aaaaaaaa-1111-4111-8111-111111111111' };
    const recent = Array.from({ length: 200 }, (_, i) => ({
      ...other, id: String(20000000 + i) + '-1111-4111-8111-111111111111', title: 'Other project ' + i,
    }));
    const state = JSON.stringify({ pinned: [saved.id] });
    localStorage.setItem('truongcode.sessions.v1', state);
    invoke.mockImplementation(async (name: string) => {
      switch (name) {
        case 'bootstrap': return snapshot({ workspace_path: here, session: activeSession, sessions: [saved, activeSession] });
        case 'get_home_overview': return { workspace_path: here,
          projects: [{ ...projects[0]!, session_count: 2 }, { ...projects[1]!, session_count: 200 }], sessions: recent };
        case 'open_session_anywhere': return snapshot({ workspace_path: here, session: saved, sessions: [saved, activeSession],
          messages: [userMessage(MESSAGE_ID, 'Opened', NOW, saved.id)] });
        case 'get_session_archives': return {};
        case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
        case 'pending_questions': case 'pending_secret_requests': case 'list_projects':
        case 'list_empty_sessions': return [];
        default: throw new Error('Unexpected IPC ' + name);
      }
    });
    await act(async () => root.render(createElement(App)));
    await act(async () => { key('b', { ctrlKey: true }, window); });
    expect(host.querySelector('.home-recents .session-result-title')?.textContent).toBe(saved.title);
    await type('@session:' + saved.id);
    expect(choices()).toHaveLength(1);
    expect(choices()[0]?.textContent).toContain('ID match');
    localStorage.setItem('truongcode.sessions.v1', JSON.stringify({ pinned: [] }));
    await act(async () => choices()[0]!.click());
    localStorage.setItem('truongcode.sessions.v1', JSON.stringify({ pinned: [saved.id], hidden: [saved.id] }));
    await act(async () => choices()[0]!.click());
    expect(invoke.mock.calls.filter(([name]) => ['closed_chat_owners', 'open_session_anywhere', 'search_sessions'].includes(name)))
      .toEqual([]);
    localStorage.setItem('truongcode.sessions.v1', state);
    await act(async () => choices()[0]!.click());
    expect(invoke.mock.calls.filter(([name]) => name === 'open_session_anywhere')).toEqual([['open_session_anywhere', {
      sessionId: saved.id, expectedWorkspace: here, expectedCreatedAt: saved.created_at,
    }]]);
  });

  it('verifies a background tab without navigating, then passes the exact owner for foreground activation', async () => {
    invoke.mockImplementation(async (name: string) => {
      switch (name) {
        case 'bootstrap': return snapshot({ workspace_path: here, session: first, sessions: [first] });
        case 'get_home_overview': return overview;
        case 'closed_chat_owners': return [{ id: other.id, workspace_path: away, created_at: other.created_at }];
        case 'open_session_anywhere': return snapshot({ workspace_path: away, session: other, sessions: [other],
          messages: [userMessage(MESSAGE_ID, 'Opened', NOW, other.id)] });
        case 'get_session_archives': return {};
        case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
        case 'pending_questions': case 'pending_secret_requests': case 'list_projects':
        case 'list_empty_sessions': return [];
        default: throw new Error('Unexpected IPC ' + name);
      }
    });
    await act(async () => root.render(createElement(App)));
    await act(async () => { key('b', { ctrlKey: true }, window); });
    await type('Topic 1');
    input().setSelectionRange(1, 3);
    expect(invoke.mock.calls.some(([name]) => name === 'closed_chat_owners')).toBe(false);
    await act(async () => {
      choices()[0]!.dispatchEvent(new MouseEvent('auxclick', { bubbles: true, button: 1, cancelable: true }));
    });
    expect(loadPreferences().openTabs.map((row) => row.sessionId)).toContain(other.id);
    expect([input().selectionStart, input().selectionEnd]).toEqual([1, 3]);
    expect(document.activeElement).toBe(input());
    expect(invoke.mock.calls.some(([name]) => name === 'open_session_anywhere')).toBe(false);
    await act(async () => choices()[0]!.click());
    expect(invoke.mock.calls).toContainEqual(['open_session_anywhere', {
      sessionId: other.id, expectedWorkspace: away, expectedCreatedAt: other.created_at,
    }]);
    expect(list()).toBeNull();
    expect(input()).toBeNull();
  });
});

it('distinguishes a pasted UUID from literal Home alternatives, even when its owner is hidden', async () => {
  const copied = { ...rows[2]!, title: other.id };
  const sampled = { ...overview, sessions: [first, other, copied] };
  await render({ overview: sampled, pinnedIds: [copied.id] });
  await type('  ' + other.id + '  ');
  expect(choices().map(row => row.firstElementChild?.textContent)).toEqual([other.title, copied.title]);
  expect(choices()[0]?.textContent).toContain('ID match');
  expect(choices()[1]?.textContent).toContain('Text match');
  expect(active()).toBeNull();
  expect(key('ArrowDown')).toBe(true);
  expect(active()?.textContent).toContain('ID match');
  await render({ overview: sampled, hiddenIds: [other.id] });
  expect(active()).toBeNull();
  expect(choices()).toHaveLength(1);
  expect(choices()[0]?.textContent).toContain('Text match');
  expect(key('Enter')).toBe(false);
  expect(pick).not.toHaveBeenCalled();
  act(() => { choices()[0]!.click(); });
  expect(pick).toHaveBeenCalledExactlyOnceWith(copied);
});

it('rejects exact mention title impostors while retaining intentional visible notes', async () => {
  const token = '@session:' + other.id;
  const copied = { ...rows[2]!, title: token };
  const descriptive = { ...rows[3]!, title: 'Discuss ' + token };
  const sampled = { ...overview, sessions: [first, other, copied, descriptive] };
  await render({ overview: sampled, hiddenIds: [other.id] });
  await type(token);
  expect(choices()).toHaveLength(1);
  expect(choices()[0]?.textContent).toContain(descriptive.title);
  expect(active()).toBeNull();
  expect(key('ArrowDown')).toBe(true);
  expect(key('Enter')).toBe(true);
  expect(pick).toHaveBeenCalledExactlyOnceWith(descriptive);
  await render({ overview: sampled });
  await type(' ');
  await type(token);
  expect(choices()).toHaveLength(2);
  expect(choices()[0]?.textContent).toContain(other.title);
  expect(choices()[1]?.textContent).toContain(descriptive.title);
});

describe('Visible Home choices', () => {
  function viewport() {
    const popup = list()!;
    const pane = popup.closest<HTMLElement>('.home-viewport')!;
    const items = choices();
    const rect = (top: number, height: number) => ({ top, bottom: top + height, height } as DOMRect);
    pane.getBoundingClientRect = () => rect(40, 300);
    popup.getBoundingClientRect = () => rect(90, 100);
    Object.defineProperty(popup, 'clientHeight', { value: 100 });
    items.forEach((item, index) => {
      const top = 4 + index * 36;
      item.getBoundingClientRect = () => rect(90 + top - popup.scrollTop, 32);
      Object.defineProperties(item, { offsetTop: { value: top }, offsetHeight: { value: 32 } });
    });
    const scroll = (top: number) => act(() => {
      popup.scrollTop = top;
      popup.dispatchEvent(new Event('scroll'));
    });
    return { popup, pane, items, scroll };
  }

  it.each(['ArrowUp', 'ArrowDown'])('disarms Enter and background opening, then re-enters visible matches with %s', async direction => {
    await render();
    await type('Topic');
    input().setSelectionRange(1, 4, 'backward');
    const { scroll, items } = viewport();
    key('ArrowDown');
    expect(active()).toBe(items[0]);
    scroll(108);
    expect(active()).toBeNull();
    expect(input().getAttribute('aria-description')).toContain('Search all');
    expect(key('Enter')).toBe(true);
    expect(key('Enter', { ctrlKey: true })).toBe(true);
    expect(pick).not.toHaveBeenCalled();
    expect(background).not.toHaveBeenCalled();
    expect(full).not.toHaveBeenCalled();
    expect(key(direction)).toBe(true);
    const index = direction === 'ArrowDown' ? 3 : 4;
    expect(active()).toBe(items[index]);
    expect(active()?.getAttribute('aria-selected')).toBe('true');
    expect(document.activeElement).toBe(input());
    expect([input().selectionStart, input().selectionEnd, input().selectionDirection]).toEqual([1, 4, 'backward']);
    expect(key('Enter')).toBe(true);
    expect(pick).toHaveBeenCalledExactlyOnceWith(rows[index]);
    expect(full).not.toHaveBeenCalled();
  });

  it('blocks a stale Enter even before scrolling is delivered, while retaining deliberate pointer and search actions', async () => {
    await render();
    await type('Topic');
    const { popup, items } = viewport();
    key('ArrowUp');
    expect(active()).toBe(items[7]);
    popup.scrollTop = 0;
    expect(key('Enter', { ctrlKey: true })).toBe(true);
    expect(background).not.toHaveBeenCalled();
    expect(active()).toBeNull();
    await render({ hiddenIds: [rows[7].id] });
    expect(key('Enter')).toBe(true);
    expect(pick).not.toHaveBeenCalled();
    act(() => items[0].click());
    expect(pick).toHaveBeenCalledExactlyOnceWith(first);
    act(() => host.querySelector<HTMLButtonElement>('.home-search-submit')!.click());
    expect(full).toHaveBeenCalledExactlyOnceWith('Topic');
    await type('Topic 1');
    expect(key('Enter')).toBe(false);
  });

  it('rechecks the enclosing Home pane on resize without losing query, background or focus', async () => {
    await render({ pickerKeymap: effectiveKeymap({}, true) });
    await type('Topic');
    const { pane, items } = viewport();
    key('ArrowDown');
    pane.getBoundingClientRect = () => ({ top: 128, bottom: 210, height: 82 } as DOMRect);
    act(() => { window.dispatchEvent(new Event('resize')); });
    expect(active()).toBeNull();
    expect(key('Enter')).toBe(true);
    expect(key('n', { ctrlKey: true })).toBe(true);
    expect(active()).toBe(items[1]);
    expect(key('Enter', { ctrlKey: true })).toBe(true);
    expect(background).toHaveBeenCalledExactlyOnceWith(other, items[1]);
    expect(input().value).toBe('Topic');
    expect(document.activeElement).toBe(input());
    expect(pick).not.toHaveBeenCalled();
    expect(full).not.toHaveBeenCalled();
  });
});
