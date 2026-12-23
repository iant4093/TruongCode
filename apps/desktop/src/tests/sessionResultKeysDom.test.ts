// @vitest-environment jsdom
import { act, createElement, type ComponentProps } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { HomeView } from '../components/HomeView';
import { SearchView } from '../components/SearchView';
import { SEARCH_DEBOUNCE_MS } from '../lib/search';
import { NOW, session } from './fixtures';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const sessions = ['One', 'Two', 'Three', 'Older'].map((title, i) => ({
  ...session({ id: 'chat-' + i, title, updated_at: NOW - (i === 3 ? 172_800_000 : i) }),
  workspace_path: '/work',
}));
const projects = ['A', 'B', 'C'].map((name) => ({ name, path: '/' + name, session_count: 1, updated_at: NOW }));
const onOpen = vi.fn();
const onMenu = vi.fn();
const common = {
  loading: false, error: null, pendingSessionId: null, onRetry: vi.fn(),
  onOpenSession: onOpen, onOpenSessionMenu: onMenu, onBackground: vi.fn(),
};
let host: HTMLDivElement;
let root: Root;
const field = () => host.querySelector<HTMLInputElement>('input[type=search]')!;
const rows = () => [...host.querySelectorAll<HTMLButtonElement>('.session-result-row')];

beforeEach(() => {
  vi.useFakeTimers({ toFake: ['Date', 'setTimeout', 'clearTimeout'] });
  vi.setSystemTime(NOW);
  vi.clearAllMocks();
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.restoreAllMocks();
  vi.useRealTimers();
  expect(onOpen).not.toHaveBeenCalled();
  expect(common.onBackground).not.toHaveBeenCalled();
});

const home = (extra?: Partial<ComponentProps<typeof HomeView>>) => act(async () => {
  root.render(createElement(HomeView, {
    ...common, overview: { workspace_path: '/work', projects, sessions },
    currentWorkspacePath: '/work', newSessionShortcut: '', projectDisabled: false,
    onOpenFolder: vi.fn(), onOpenProject: onOpen, onProjectMenu: onMenu, onSearch: vi.fn(),
    onCreateSession: vi.fn(), onImportSession: vi.fn(), ...extra,
  }));
});
const search = (extra?: Partial<ComponentProps<typeof SearchView>>) => act(async () => {
  root.render(createElement(SearchView, {
    ...common, sessions, initialQuery: '', focusSignal: 1, searchShortcut: '',
    onUnarchive: vi.fn(), onUnhide: vi.fn(), ...extra,
  }));
});
function key(key: string, options: KeyboardEventInit = {}, target = document.activeElement!, consumed = false) {
  const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...options });
  if (consumed) event.preventDefault();
  act(() => { target.dispatchEvent(event); });
  return event.defaultPrevented;
}
function move(keyName: string, destination: HTMLElement) {
  expect(key(keyName)).toBe(true);
  expect(document.activeElement).toBe(destination);
}

describe('result navigation', () => {
  it('traverses Home recents across date groups, keeping the project list independent', async () => {
    await home({ pendingSessionId: sessions[1]!.id });
    const first = rows()[0]!, last = rows()[3]!;
    expect(host.querySelectorAll('.home-group')).toHaveLength(2);
    expect(field().getAttribute('aria-keyshortcuts')).toBe('ArrowDown');
    expect(first.getAttribute('aria-keyshortcuts')).toContain('End');
    field().focus();
    move('ArrowDown', first);
    move('ArrowDown', rows()[2]!);
    move('ArrowDown', last);
    move('ArrowDown', last);
    move('Home', first);
    move('ArrowUp', field());
    const projects = host.querySelectorAll<HTMLButtonElement>('.home-project-row');
    projects[0]!.focus();
    move('ArrowUp', projects[0]!);
    move('End', projects[2]!);
    move('ArrowDown', projects[2]!);
    move('ArrowUp', projects[1]!);
    move('Home', projects[0]!);
    expect(key('F10', { shiftKey: true })).toBe(true);
    expect(onMenu).toHaveBeenCalledTimes(1);
  });

  it('navigates live Search hits in displayed order and preserves caret and filters', async () => {
    const native = sessions.map((row, index) => ({
      ...row, id: String(index + 1).repeat(8) + '-1111-4111-8111-111111111111',
    }));
    invoke.mockResolvedValueOnce(native.slice().reverse().map((row) => ({
      ...row, match_count: 1, snippets: [{ source: 'message', text: 'result', highlights: [] }],
    })));
    await search({
      sessions: native, initialQuery: 'result', archivedIds: [native[1]!.id], pendingDeletedIds: [native[0]!.id],
    });
    expect(rows()).toHaveLength(0);
    expect(key('ArrowDown')).toBe(false);
    await act(async () => { await vi.advanceTimersByTimeAsync(SEARCH_DEBOUNCE_MS + 1); });
    expect(rows().map((row) => row.querySelector('.session-result-title')?.textContent)).toEqual(['Older', 'Three']);
    field().setSelectionRange(1, 4, 'backward');
    const first = rows()[0]!, last = rows()[1]!;
    const scroll = vi.fn();
    last.scrollIntoView = scroll;
    move('ArrowDown', first);
    move('End', last);
    expect(scroll).toHaveBeenCalledWith({ block: 'nearest', inline: 'nearest' });
    move('Home', first);
    move('ArrowUp', field());
    expect([field().value, field().selectionStart, field().selectionEnd, field().selectionDirection])
      .toEqual(['result', 1, 4, 'backward']);
    expect(invoke).toHaveBeenCalledTimes(1);
    expect(invoke).toHaveBeenCalledWith('search_sessions', {
      query: 'result', limit: 50,
      request: {
        consumer: expect.stringMatching(/^[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}$/),
        sequence: 1,
      },
      visibility: {
        archived: [native[1]!.id], hidden: [], pinned: [], omitted: [native[0]!.id],
        showHidden: false, showArchived: false,
      },
    });
  });

  it('skips collapsed or inert rows and permits visible hidden and archived matches without touching actions', async () => {
    await search({ hiddenIds: ['chat-1'], archivedIds: ['chat-2'] });
    expect(rows()).toHaveLength(2);
    for (const toggle of host.querySelectorAll<HTMLButtonElement>('.search-archived-toggle')) {
      toggle.focus();
      expect(key('ArrowDown')).toBe(false);
      act(() => toggle.click());
    }
    expect(rows()).toHaveLength(4);
    const buttons = rows();
    const first = buttons[0]!, hidden = buttons[1]!, archived = buttons[2]!, last = buttons[3]!;
    first.focus();
    move('ArrowDown', hidden);
    move('ArrowDown', archived);
    for (const action of host.querySelectorAll<HTMLElement>('.session-result-unarchive')) {
      action.focus();
      expect(key('ArrowUp')).toBe(false);
      expect(document.activeElement).toBe(action);
    }
    first.focus();
    hidden.parentElement!.hidden = true;
    archived.parentElement!.setAttribute('inert', '');
    move('ArrowDown', last);
    expect(rows().every((el) => el.tabIndex === 0)).toBe(true);
    expect(key('Tab')).toBe(false);
    expect(key('F10', { shiftKey: true })).toBe(true);
    expect(onMenu).toHaveBeenCalledWith(sessions[3], last, expect.anything());
  });

  it('leaves native editing, composition, modified keys and unrelated controls alone', async () => {
    await search();
    const input = field();
    for (const name of ['Home', 'End', 'ArrowUp', 'ArrowLeft', 'Tab', 'Enter']) expect(key(name)).toBe(false);
    for (const options of [{ ctrlKey: true }, { metaKey: true }, { altKey: true }, { shiftKey: true },
      { isComposing: true }, { keyCode: 229 }]) expect(key('ArrowDown', options)).toBe(false);
    expect(document.activeElement).toBe(input);
    key('ArrowDown', {}, input, true);
    expect(document.activeElement).toBe(input);
    input.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true }));
    expect(key('ArrowDown')).toBe(false);
    input.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true }));
    move('ArrowDown', rows()[0]!);
    expect(key('ArrowDown', {}, input)).toBe(false);
    for (const name of ['ArrowLeft', 'ArrowRight', 'Enter', ' ', 'Tab', 'Escape']) expect(key(name)).toBe(false);
    expect(key('End', { shiftKey: true })).toBe(false);
  });

  it('does not move focus behind a menu or modal, or when no eligible result is available', async () => {
    await search();
    const overlay = document.createElement('div');
    host.append(overlay);
    for (const role of ['menu', 'alertdialog', 'dialog']) {
      overlay.setAttribute('role', role);
      expect(key('ArrowDown')).toBe(false);
      expect(document.activeElement).toBe(field());
    }
    overlay.remove();
    await search({ sessions: [sessions[0]!], pendingSessionId: sessions[0]!.id });
    expect(key('ArrowDown')).toBe(false);
    expect(field().hasAttribute('aria-keyshortcuts')).toBe(false);
    await search({ sessions: [] });
    expect(key('ArrowDown')).toBe(false);
    expect(document.activeElement).toBe(field());
  });
});

it('does not act on held, composing or modified result activation keys', async () => {
  await search();
  const first = rows()[0]!;
  first.focus();
  for (const init of [{ repeat: true }, { isComposing: true }, { keyCode: 229 },
    { ctrlKey: true }, { metaKey: true }, { shiftKey: true }, { altKey: true }]) {
    expect(key('Enter', init)).toBe(true);
    expect(key(' ', init)).toBe(true);
  }
  expect(key('Enter')).toBe(false);
  expect(key(' ')).toBe(false);
  expect(key('Tab')).toBe(false);
  expect(document.activeElement).toBe(first);
  expect(onOpen).not.toHaveBeenCalled();
});
