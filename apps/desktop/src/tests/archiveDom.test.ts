// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { SessionDto, WorkspaceSnapshot } from '../contract';
import { PREFS_STORAGE_KEY, loadPreferences } from '../lib/preferences';
import { emitToast } from '../lib/toastBus';
import { setFieldValue } from '../lib/fieldEdit';
import { emptySessionUiState, loadSessionState, saveSessionState } from '../lib/sessionState';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const active: SessionDto = {
  id: '10000000-1000-4000-8000-100000000001', parent_id: null,
  title: 'Current chat', mode: 'build', model_id: 'test', created_at: 1, updated_at: 2,
};
const other = { ...active, id: '10000000-1000-4000-8000-100000000002', title: 'Other chat' };
const snapshot: WorkspaceSnapshot = {
  session: active, sessions: [active, other], workspace_path: '/work/demo',
  model_id: 'test', mode: 'build', busy: false, running_session_id: null,
  running_session_ids: [], models: [], reasoning_effort: null, reasoning_variants: [], warnings: [],
  messages: [{
    id: 'message', session_id: active.id, role: 'user', created_at: 2,
    parts: [{ type: 'text', text: 'Current prompt' }],
  }],
};

let root: Root;
let container: HTMLDivElement;
beforeEach(() => {
  localStorage.clear();
  vi.stubGlobal('matchMedia', () => ({
    matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn(),
  }));
  invoke.mockReset();
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  localStorage.clear();
});

type Replay = {
  expectedWorkspace: string;
  owners: [string, string, number][];
  archived: boolean;
};

async function mount(load?: () => Promise<Record<string, boolean>>, controls: {
  replay?: (args: Replay) => Promise<boolean>;
  persist?: (id: string, archived: boolean) => Promise<void>;
  bootstrap?: () => WorkspaceSnapshot;
} = {}) {
  invoke.mockImplementation(async (command: string, args: Replay & { sessionId: string }) => {
    switch (command) {
      case 'bootstrap': return controls.bootstrap?.() ?? snapshot;
      case 'get_session_archives': if (load) return load(); break;
      case 'set_session_archived': if (load) return controls.persist?.(args.sessionId, args.archived); break;
      case 'replay_session_archives': if (controls.replay) return controls.replay(args); break;
      case 'get_home_overview': return { workspace_path: '/work/demo', sessions: [], projects: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'prune_empty_sessions':
      case 'list_empty_sessions':
      case 'list_projects':
      case 'pending_questions':
      case 'pending_secret_requests': return [];
    }
    throw new Error('Unavailable ' + command);
  });
  await act(async () => root.render(createElement(App)));
}

async function toggle() {
  await act(async () => {
    window.dispatchEvent(new KeyboardEvent('keydown', {
      key: 's', code: 'KeyS', ctrlKey: true, shiftKey: true, bubbles: true, cancelable: true,
    }));
  });
}

describe('workbench archive sync', () => {
  it('applies native changes before pruning and refreshes archives after returning to the window', async () => {
    saveSessionState({ ...emptySessionUiState(), archived: ['legacy', active.id], pinned: ['pin'] });
    let archived = true;
    await mount(async () => ({ [active.id]: false, [other.id]: archived }));
    expect(loadSessionState().archived).toEqual(['legacy', other.id]);
    expect(loadSessionState().pinned).toEqual(['pin']);
    expect(invoke).toHaveBeenCalledWith('prune_empty_sessions', {
      keepIds: expect.arrayContaining([other.id, 'legacy', 'pin']),
      expectedWorkspace: snapshot.workspace_path,
    });
    archived = false;
    vi.spyOn(Date, 'now').mockReturnValue(Date.now() + 5000);
    await act(async () => { window.dispatchEvent(new Event('focus')); });
    expect(loadSessionState().archived).toEqual(['legacy']);
  });

  it('does not hold startup or let a slow native read undo a later archive and restore', async () => {
    let resolve!: (rows: Record<string, boolean>) => void;
    const response = new Promise<Record<string, boolean>>((done) => { resolve = done; });
    await mount(() => response);
    expect(container.querySelector('.composer-dock textarea')).not.toBeNull();
    await toggle();
    expect(loadSessionState().archived).toEqual([active.id]);
    await toggle();
    expect(invoke).toHaveBeenCalledWith('set_session_archived', { sessionId: active.id, archived: true });
    expect(invoke).toHaveBeenCalledWith('set_session_archived', { sessionId: active.id, archived: false });
    await act(async () => resolve({ [active.id]: true, [other.id]: true }));
    expect(loadSessionState().archived).toEqual([other.id]);
  });

  it('retains local archiving when both native commands are missing', async () => {
    await mount();
    await toggle();
    expect(loadSessionState().archived).toEqual([active.id]);
    expect(container.querySelector('.composer-dock textarea')).not.toBeNull();
  });
});

function button(selector: string) {
  const target = document.querySelector<HTMLButtonElement>(selector);
  expect(target, selector).not.toBeNull();
  return target!;
}

async function archiveOther() {
  const actions = button('.session-row-wrap[data-session-id="' + other.id + '"] .session-row-actions');
  await act(async () => actions.click());
  await act(async () => button('[data-session-action="archive"]').click());
}

async function chord(options: KeyboardEventInit = {}, target: HTMLElement = document.body) {
  const event = new KeyboardEvent('keydown', {
    key: 'z', code: 'KeyZ', ctrlKey: true, cancelable: true, bubbles: true, ...options,
  });
  await act(async () => {
    if (target === document.body) (document.activeElement as HTMLElement)?.blur();
    else target.focus();
    target.dispatchEvent(event);
  });
  return event.defaultPrevented;
}

const undo = () => button('.toast-action[aria-label^="Undo archive"]');
const redo = () => button('.toast-action[aria-label^="Redo archive"]');
const archived = () => loadSessionState().archived;
const owner = (row: SessionDto) => [row.id, snapshot.workspace_path, row.created_at];

describe('grouped archive undo', () => {
  it('preserves Find selection on pointer dismissal and keeps undo blocked until Find closes', async () => {
    const replay = vi.fn(async () => true);
    await mount(async () => ({}), { replay });
    await archiveOther();
    await act(async () => { emitToast('info', 'Other confirmation'); });
    await chord({ key: 'f', code: 'KeyF' });
    const field = container.querySelector<HTMLInputElement>('.session-find-bar .find-input')!;
    await act(async () => {
      field.focus();
      setFieldValue(field, 'Current prompt', 0);
      field.setSelectionRange(1, 6, 'backward');
    });
    const press = (target: Element, button = 0) => {
      const event = new MouseEvent('mousedown', { button, bubbles: true, cancelable: true });
      target.dispatchEvent(event);
      return event.defaultPrevented;
    };
    const toast = container.querySelector('.toast-stack .toast:last-child')!;
    const close = toast.querySelector<HTMLButtonElement>('.toast-close')!;
    expect(press(toast.querySelector('.toast-text')!)).toBe(false);
    expect(press(close, 1)).toBe(false);
    expect(press(close, 2)).toBe(false);
    expect(press(close.querySelector('svg')!)).toBe(true);
    await act(async () => close.click());
    expect(toast.isConnected).toBe(false);
    expect(document.activeElement).toBe(field);
    expect(undo().disabled).toBe(true);
    await act(async () => undo().click());
    expect(replay).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(field);
    expect([field.selectionStart, field.selectionEnd, field.selectionDirection]).toEqual([1, 6, 'backward']);
    await chord({ key: 'Escape', code: 'Escape', ctrlKey: false }, field);
    expect(undo().disabled).toBe(false);
    const row = button('.session-row.is-active');
    await act(async () => row.focus());
    expect(press(undo())).toBe(true);
    await act(async () => undo().click());
    expect(replay).toHaveBeenCalledOnce();
    expect(document.activeElement).toBe(row);
  });

  it('leaves an explicit focus transfer by the toast action intact', async () => {
    const replay = vi.fn(async () => {
      container.querySelector<HTMLTextAreaElement>('.composer-input')!.focus();
      return true;
    });
    await mount(async () => ({}), { replay });
    await archiveOther();
    const row = button('.session-row.is-active');
    await act(async () => row.focus());
    expect(document.activeElement).toBe(row);
    const action = undo();
    await act(async () => {
      action.dispatchEvent(new MouseEvent('mousedown', { bubbles: true, cancelable: true }));
      action.click();
    });
    expect(replay).toHaveBeenCalledOnce();
    expect(document.activeElement).toBe(container.querySelector('.composer-input'));
  });

  it('keeps actions usable without taking the draft focus when other toasts arrive', async () => {
    const replay = vi.fn(async () => true);
    await mount(async () => ({}), { replay });
    await archiveOther();
    const draft = container.querySelector<HTMLTextAreaElement>('.composer-dock textarea')!;
    await act(async () => {
      draft.focus();
      emitToast('info', 'Other confirmation');
    });
    const stack = container.querySelector<HTMLElement>('.toast-stack')!;
    expect(stack.children).toHaveLength(2);
    expect(stack.style.maxHeight).toMatch(/px$/);
    const action = undo();
    const down = new MouseEvent('mousedown', { button: 0, bubbles: true, cancelable: true });
    action.dispatchEvent(down);
    expect(down.defaultPrevented).toBe(true);
    await act(async () => action.click());
    expect(replay).toHaveBeenCalledOnce();
    expect(document.activeElement).toBe(draft);
    expect(archived()).toEqual([]);
    expect(stack.textContent).toContain('Other confirmation');
    await act(async () => redo().focus());
    expect(document.activeElement).toBe(redo());
    await act(async () => redo().click());
    expect(replay).toHaveBeenCalledTimes(2);
    expect(archived()).toEqual([other.id]);
  });


  it('offers one exact group, ignores old and duplicate actions, and preserves focus and unrelated choices', async () => {
    const replay = vi.fn(async (_args: Replay) => true);
    saveSessionState({ ...emptySessionUiState(), pinned: ['pinned'], archived: ['legacy'] });
    await mount(async () => ({}), { replay });
    await archiveOther();
    const old = undo();
    await toggle();
    expect(archived()).toEqual(['legacy', other.id, active.id]);
    expect(document.querySelectorAll('.toast-action')).toHaveLength(1);
    expect(undo().getAttribute('aria-label')).toBe('Undo archive of 2 sessions');
    await act(async () => old.click());
    expect(replay).not.toHaveBeenCalled();
    const action = undo();
    await act(async () => { action.click(); action.click(); });
    expect(replay).toHaveBeenCalledTimes(1);
    expect(replay).toHaveBeenCalledWith({
      expectedWorkspace: snapshot.workspace_path, owners: [owner(other), owner(active)], archived: false,
    });
    expect(archived()).toEqual(['legacy']);
    expect(loadSessionState().pinned).toEqual(['pinned']);
    expect(await chord({ shiftKey: true })).toBe(true);
    expect(replay.mock.calls.at(-1)?.[0].archived).toBe(true);
    expect(archived()).toEqual(['legacy', other.id, active.id]);
    expect(await chord()).toBe(true);
    expect(await chord({ key: 'y', code: 'KeyY' })).toBe(true);
    expect(archived()).toEqual(['legacy', other.id, active.id]);
    expect(invoke.mock.calls.filter(([name]) =>
      ['open_session', 'open_workspace', 'send_prompt', 'delete_session'].includes(name))).toEqual([]);
  });

  it('leaves ordinary editing, menus, composition, repeats and stale targets alone', async () => {
    const replay = vi.fn(async () => true);
    await mount(async () => ({}), { replay });
    await toggle();
    const draft = container.querySelector<HTMLTextAreaElement>('.composer-dock textarea')!;
    expect(await chord({}, draft)).toBe(false);
    expect(await chord({ shiftKey: true }, draft)).toBe(false);
    const editor = document.createElement('div');
    editor.tabIndex = 0;
    editor.setAttribute('contenteditable', 'true');
    container.appendChild(editor);
    expect(await chord({}, editor)).toBe(false);
    editor.remove();
    const form = document.createElement('form');
    const native = document.createElement('button');
    form.appendChild(native);
    container.querySelector('.app-sidebar')!.appendChild(form);
    expect(await chord({}, native)).toBe(false);
    form.remove();
    const modal = document.createElement('dialog');
    modal.setAttribute('aria-modal', 'true');
    container.appendChild(modal);
    expect(await chord()).toBe(false);
    modal.remove();
    expect(await chord({ isComposing: true })).toBe(false);
    expect(await chord({ altKey: true })).toBe(false);
    expect(await chord({ metaKey: true })).toBe(false);
    expect(await chord({ repeat: true })).toBe(true);
    expect(replay).not.toHaveBeenCalled();
    expect(archived()).toEqual([active.id]);
    expect(await chord()).toBe(true);
    expect(archived()).toEqual([]);
    await act(async () => redo().click());
    expect(archived()).toEqual([active.id]);
  });

  it('keeps keyboard undo after dismissal, separates dismissed groups and clears redo after an edit', async () => {
    const replay = vi.fn(async (_args: Replay) => true);
    await mount(async () => ({}), { replay });
    await archiveOther();
    const close = undo().closest('.toast')!.querySelector<HTMLButtonElement>('.toast-close')!;
    await act(async () => close.click());
    await toggle();
    expect(undo().getAttribute('aria-label')).toBe('Undo archive');
    await act(async () => undo().click());
    expect(replay.mock.calls.at(-1)?.[0].owners).toEqual([owner(active)]);
    expect(archived()).toEqual([other.id]);
    await toggle();
    expect(await chord({ shiftKey: true })).toBe(false);
    vi.spyOn(Date, 'now').mockReturnValue(Date.now() + 301_000);
    expect(await chord()).toBe(false);
    expect(archived()).toEqual([other.id, active.id]);
  });

  it('drops a failed initial write without replaying the rest of its group', async () => {
    let reject!: () => void;
    const wait = new Promise<void>((_resolve, fail) => { reject = () => fail(new Error('offline')); });
    const replay = vi.fn(async () => true);
    await mount(async () => ({}), {
      replay, persist: (id) => id === other.id ? wait : Promise.resolve(),
    });
    await archiveOther();
    await toggle();
    await act(async () => undo().click());
    expect(replay).not.toHaveBeenCalled();
    await act(async () => reject());
    expect(archived()).toEqual([other.id, active.id]);
    expect(replay).not.toHaveBeenCalled();
    expect(await chord({ shiftKey: true })).toBe(false);
  });

  it('lets a manual restore retire the group and rejects a lost native reply', async () => {
    const replay = vi.fn(async () => { throw new Error('unavailable'); });
    await mount(async () => ({}), { replay });
    await toggle();
    await toggle();
    expect(archived()).toEqual([]);
    expect(await chord()).toBe(false);
    expect(replay).not.toHaveBeenCalled();
    await toggle();
    await act(async () => undo().click());
    expect(archived()).toEqual([active.id]);
    expect(document.querySelector('.toast-action[aria-label*="archive"]')).toBeNull();
    expect(await chord({ shiftKey: true })).toBe(false);
    expect(replay).toHaveBeenCalledTimes(1);
  });

  it('does not issue an undo for a changed local archive', async () => {
    const replay = vi.fn(async () => true);
    await mount(async () => ({}), { replay });
    await toggle();
    saveSessionState({ ...loadSessionState(), archived: ['elsewhere'] });
    await act(async () => undo().click());
    expect(replay).not.toHaveBeenCalled();
    expect(archived()).toEqual(['elsewhere']);
    expect(await chord({ shiftKey: true })).toBe(false);
  });

  it('rechecks every row after a native conflict and never authorizes redo on rejection', async () => {
    const current: Record<string, boolean> = {};
    const replay = vi.fn(async () => {
      current[active.id] = false;
      return false;
    });
    await mount(async () => ({ ...current }), {
      replay, persist: async (id, value) => { current[id] = value; },
    });
    await archiveOther();
    await toggle();
    await act(async () => undo().click());
    expect(replay).toHaveBeenCalledTimes(1);
    expect(archived()).toEqual([other.id]);
    expect(await chord({ shiftKey: true })).toBe(false);
    expect(invoke.mock.calls.filter(([name]) => name === 'set_session_archived')).toHaveLength(2);
  });

  it('orders a later manual toggle after a pending replay and rejects its obsolete response', async () => {
    let finish!: (ok: boolean) => void;
    const response = new Promise<boolean>((resolve) => { finish = resolve; });
    const replay = vi.fn(() => response);
    const persist = vi.fn(async () => {});
    await mount(async () => ({}), { replay, persist });
    await toggle();
    await act(async () => undo().click());
    expect(replay).toHaveBeenCalledTimes(1);
    await toggle();
    expect(archived()).toEqual([]);
    expect(persist).toHaveBeenCalledTimes(1);
    await act(async () => finish(true));
    expect(persist).toHaveBeenCalledTimes(2);
    expect(persist).toHaveBeenLastCalledWith(active.id, false);
    expect(archived()).toEqual([]);
    expect(await chord({ shiftKey: true })).toBe(false);
  });
});

describe('archive replay scope and tabs', () => {
  function seedTabs() {
    localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
      activeTabId: 'active',
      openTabs: [
        { id: 'before', sessionId: other.id, lastUsedAt: 9 },
        { id: 'active', sessionId: active.id, lastUsedAt: 13 },
        { id: 'after', sessionId: other.id, lastUsedAt: 11 },
      ],
    }));
  }

  const tabs = () => loadPreferences().openTabs.map((tab) => tab.id);

  it('ignores an older complete response while the replacement read is pending', async () => {
    seedTabs();
    const reads: ((rows: Record<string, boolean>) => void)[] = [];
    await mount(() => new Promise(done => { reads.push(done); }));
    vi.spyOn(Date, 'now').mockReturnValue(Date.now() + 5000);
    await act(async () => { window.dispatchEvent(new Event('focus')); });
    expect(reads).toHaveLength(2);
    await act(async () => reads[0]!({}));
    await act(async () => button('[role=tab][data-tab-id="before"]').click());
    expect(invoke.mock.calls.filter(([name]) => name === 'load_session')).toEqual([]);
    expect(tabs()).toEqual(['before', 'active', 'after']);
    await act(async () => reads[1]!({ [other.id]: true }));
    expect(tabs()).toEqual(['active']);
  });

  it('applies an explicit archive even when the startup read has not settled', async () => {
    seedTabs();
    let resolve!: (value: Record<string, boolean>) => void;
    const pending = new Promise<Record<string, boolean>>(done => { resolve = done; });
    await mount(() => pending);
    await archiveOther();
    expect(tabs()).toEqual(['active']);
    await act(async () => resolve({ [other.id]: false }));
    expect(archived()).toEqual([other.id]);
    expect(tabs()).toEqual(['active']);
  });

  it('keeps cached archives provisional until a current read reconciles them', async () => {
    seedTabs();
    saveSessionState({ ...emptySessionUiState(), archived: [other.id] });
    let resolve!: (value: Record<string, boolean>) => void;
    const pending = new Promise<Record<string, boolean>>(done => { resolve = done; });
    await mount(() => pending);
    expect(tabs()).toEqual(['before', 'active', 'after']);
    await act(async () => resolve({ [other.id]: false }));
    expect(tabs()).toEqual(['before', 'active', 'after']);
    expect(archived()).toEqual([]);
  });

  it('removes inactive workers with their archived parent and keeps the live owner', async () => {
    const worker = { ...other, parent_id: active.id };
    seedTabs();
    let resolve!: (value: Record<string, boolean>) => void;
    const pending = new Promise<Record<string, boolean>>(done => { resolve = done; });
    await mount(() => pending, { bootstrap: () => ({ ...snapshot, sessions: [active, worker] }) });
    await act(async () => button('[role=tab][data-tab-id="before"]').click());
    await act(async () => resolve({ [active.id]: true }));
    expect(tabs()).toEqual(['active']);
    expect(loadPreferences().activeTabId).toBe('active');
    expect(invoke.mock.calls.filter(([name]) => name === 'load_session' || name === 'open_session_anywhere')).toEqual([]);
  });

  it('returns both auto-closed primary tabs without selecting a chat, including after redo', async () => {
    seedTabs();
    await mount(async () => ({}), { replay: async () => true });
    expect(tabs()).toEqual(['before', 'active', 'after']);
    await archiveOther();
    expect(tabs()).toEqual(['active']);
    await act(async () => undo().click());
    expect(tabs()).toEqual(['before', 'active', 'after']);
    expect(loadPreferences().activeTabId).toBe('active');
    await act(async () => redo().click());
    expect(tabs()).toEqual(['active']);
    expect(await chord()).toBe(true);
    expect(tabs()).toEqual(['before', 'active', 'after']);
    expect(invoke.mock.calls.filter(([name]) => ['open_session', 'open_workspace'].includes(name))).toEqual([]);
  });

  it('leaves a concurrent tab change alone and still reflects the committed restore', async () => {
    seedTabs();
    await mount(async () => ({}), { replay: async () => {
      const current = loadPreferences();
      localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
        ...current, openTabs: [...current.openTabs, { id: 'new', sessionId: 'later' }],
      }));
      return true;
    } });
    await archiveOther();
    await act(async () => undo().click());
    expect(archived()).toEqual([]);
    expect(tabs()).toEqual(['active', 'new']);
    expect(redo().closest('.toast')?.textContent).toContain('Could not reopen the background tabs.');
  });

  it.each(['deleted', 'changed'] as const)('rejects a %s second owner before dispatching the batch', async (change) => {
    let display = snapshot;
    const replay = vi.fn(async () => true);
    await mount(async () => ({}), { replay, bootstrap: () => display });
    await archiveOther();
    await toggle();
    display = {
      ...snapshot, sessions: change === 'deleted' ? [active] : [active, { ...other, created_at: 98 }],
    };
    vi.spyOn(Date, 'now').mockReturnValue(Date.now() + 2000);
    await act(async () => { window.dispatchEvent(new Event('focus')); });
    await act(async () => undo().click());
    expect(replay).not.toHaveBeenCalled();
    expect(archived()).toEqual([other.id, active.id]);
  });

  it.each(['saving', 'replaying'] as const)('retires pending work after switching away and back while %s', async (phase) => {
    let display = snapshot;
    let finish!: (result: boolean) => void;
    const pause = new Promise<boolean>((resolve) => { finish = resolve; });
    const replay = vi.fn(() => pause);
    await mount(async () => ({}), {
      replay, bootstrap: () => display,
      persist: async () => { if (phase === 'saving') await pause; },
    });
    await toggle();
    await act(async () => undo().click());
    const expected = phase === 'replaying' ? 1 : 0;
    expect(replay).toHaveBeenCalledTimes(expected);
    const clock = vi.spyOn(Date, 'now');
    for (const current of [
      { ...snapshot, workspace_path: '/elsewhere', session: null, sessions: [], messages: [] }, snapshot,
    ]) {
      display = current;
      clock.mockReturnValue(Date.now() + 2000);
      await act(async () => { window.dispatchEvent(new Event('focus')); });
    }
    await act(async () => finish(true));
    expect(replay).toHaveBeenCalledTimes(expected);
    expect(archived()).toEqual([active.id]);
    expect(document.querySelector('.toast-action[aria-label*="archive"]')).toBeNull();
    expect(await chord({ shiftKey: true })).toBe(false);
  });
});
