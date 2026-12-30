// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { App } from '../App';
import { PinFolderHeader } from '../components/PinFolders';
import { hideContextMenu } from '../components/ContextMenu';
import { draftStorageKey, saveDrafts } from '../lib/drafts';
import { PREFS_STORAGE_KEY } from '../lib/preferences';
import { loadSessionState, SESSION_STATE_STORAGE_KEY } from '../lib/sessionState';
import type { PinFolder } from '../lib/pinFolders';
import { MESSAGE_ID, NOW, session, snapshot, userMessage } from './fixtures';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const sessions = ['Alpha', 'Beta', 'Gamma', 'Delta'].map((title, i) =>
  session({ id: String(i + 1).repeat(8) + '-1111-4111-8111-111111111111', title, updated_at: NOW - i }));
const workspace = '/work/demo';
const id = (index: number) => sessions[index]!.id;
const pinned = [id(1), id(2), id(0), id(3)];
const member = (index: number) => ({ id: id(index), createdAt: sessions[index]!.created_at });
const group: PinFolder = {
  id: 'first', name: 'Build', workspace, members: [member(0), member(1), member(2)], collapsed: false,
};
const node = <T extends HTMLElement = HTMLElement>(query: string) => {
  const found = document.querySelector<T>(query);
  if (!found) throw new Error('Missing ' + query);
  return found;
};
const recent = (n: number) => node('.session-row[data-session-id="' + id(n) + '"]');
const names = () => [...document.querySelectorAll<HTMLElement>('[role=tab][data-tab-id]')]
  .map((element) => element.dataset.tabId);
const item = (key: string) => node('[data-menu-item="' + key + '"]');
const action = (key: string) => node('[data-session-action="' + key + '"]');
const draft = () => node<HTMLTextAreaElement>('textarea').value;
const field = () => node<HTMLInputElement>('.pin-folder-dialog input');
const toggle = () => node('.pin-folder-heading .tab-section-toggle');
const confirm = () => node<HTMLButtonElement>('.pin-folder-dialog .button-primary');
const undo = () => [...document.querySelectorAll('button')].find((button) => button.textContent === 'Undo')!;
const visible = () => [...document.querySelectorAll<HTMLElement>('.pin-folder-members .session-row')]
  .map((row) => row.dataset.sessionId);
const folders = () => loadSessionState().pinFolders;
const click = (target: HTMLElement, type = 'click') => act(async () => {
  target.dispatchEvent(new MouseEvent(type, { bubbles: true, cancelable: true, button: type === 'click' ? 0 : 2 }));
});
const context = (target: HTMLElement) => click(target, 'contextmenu');
const key = (target: EventTarget, value: string, options: KeyboardEventInit = {}) => act(async () => {
  target.dispatchEvent(new KeyboardEvent('keydown', { key: value, bubbles: true, cancelable: true, ...options }));
});
const setName = (name: string) => act(async () => {
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(field(), name);
  field().dispatchEvent(new Event('input', { bubbles: true }));
});
const destination = (choice: string) => act(async () => {
  const select = node<HTMLSelectElement>('.pin-folder-dialog select');
  select.value = choice;
  select.dispatchEvent(new Event('change', { bubbles: true }));
});
const organize = async (index: number) => {
  await context(recent(index));
  await click(action('pin-folder'));
};
const forbidden = () => invoke.mock.calls.filter(([command]) =>
  ['send_prompt', 'new_session', 'delete_session', 'load_session', 'open_session_anywhere', 'stop_turn',
    'stop_session_turn', 'cancel_turn'].includes(command));
let container: HTMLDivElement;
let root: Root;
const reload = async () => {
  act(() => { hideContextMenu(); root.unmount(); });
  root = createRoot(container);
  await act(async () => root.render(createElement(App)));
};

beforeEach(() => {
  invoke.mockReset();
  localStorage.clear();
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => { hideContextMenu(); root.unmount(); });
  container.remove();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  localStorage.clear();
});

async function mount(options: {
  top?: boolean;
  folders?: PinFolder[];
  running?: number;
  worker?: boolean;
  partial?: boolean;
  conflicting?: boolean;
  stale?: boolean;
  move?: 'accept' | 'reject' | 'changed';
} = {}) {
  const worker = session({ id: 'aaaaaaaa-1111-4111-8111-111111111111', title: 'Worker', parent_id: id(1) });
  const leaf = session({ id: 'bbbbbbbb-1111-4111-8111-111111111111', title: 'Leaf', parent_id: worker.id });
  const running = options.running !== undefined ? sessions[options.running] : options.worker ? leaf : undefined;
  const rows = options.partial ? sessions.filter((row) => row.id !== id(1)) : [...sessions];
  if (options.worker) rows.push(worker, leaf);
  if (options.stale) rows[1] = { ...sessions[1]!, created_at: NOW };
  const display = () => snapshot({
    session: sessions[0]!, sessions: rows, busy: !!running,
    running_session_id: running?.id ?? null, running_session_ids: running ? [running.id] : [],
    messages: [userMessage(MESSAGE_ID, 'Keep this thread', NOW, id(0))],
  });
  const openTabs = sessions.map((s) => ({ id: s.title, sessionId: s.id }));
  openTabs.push({ id: 'Beta2', sessionId: id(1) });
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
    openTabs, activeTabId: 'Alpha', interfaceLayout: options.top ? 'top' : 'side',
  }));
  localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({
    pinned, pinFolders: options.folders, unread: [id(1), id(2)], muted: [id(1)],
  }));
  saveDrafts({ [draftStorageKey(id(0))]: 'Keep my draft' });
  invoke.mockImplementation(async (command: string) => {
    switch (command) {
      case 'bootstrap': return display();
      case 'move_session_targets': return {
        session_id: id(1), workspace_path: workspace, warnings: [],
        groups: [{
          project_path: '/other', project_name: 'Other', is_active: false, is_current: false,
          locations: [{ path: '/other', name: 'Other', kind: 'root', branch: null, is_current: false, is_active: false }],
        }],
      };
      case 'prepare_session_move': return {
        session_id: id(1), review_id: 'review', title: 'Beta', source: workspace,
        destination: '/other', workers: 0, snapshots: 0, branch: null,
      };
      case 'discard_session_move': return;
      case 'move_session':
        if (options.move === 'reject') throw new Error('Move unavailable');
        if (options.move === 'changed') {
          localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({
            pinned, pinFolders: [{ ...group, name: 'Newer', members: [member(0)] }],
          }));
        }
        return { ...display(), sessions: rows.filter((row) => row.id !== id(1)) };
      case 'get_home_overview': return {
        workspace_path: workspace, projects: [],
        sessions: options.conflicting ? [{ ...sessions[1], workspace_path: '/other' }] : [],
      };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_projects': case 'list_empty_sessions':
      case 'pending_questions': case 'pending_secret_requests': return [];
      default: throw new Error('Unexpected native command ' + command);
    }
  });
  await act(async () => root.render(createElement(App)));
  expect(node('[role=tab][data-tab-id=Alpha]').getAttribute('aria-selected')).toBe('true');
  return { worker, leaf };
}

describe('grouped pins in the recent sidebar', () => {
  it('retains the status contrast only while the disabled heading actually shows a signal', () => {
    const controls = {
      workspace, folders: [group], owners: new Map(), order: [], revision: 1, owner: 1,
      move: () => false, blocked: true, toggle: vi.fn(), menu: vi.fn(),
    };
    for (const mark of ['approval', 'failed', 'question', 'unread', undefined] as const) {
      act(() => root.render(createElement(PinFolderHeader, {
        controls, folder: group, count: 3, active: true, running: 1, mark, unread: mark === 'unread' ? 1 : 0,
      })));
      expect(toggle().matches(':disabled')).toBe(true);
      expect(toggle().hasAttribute('data-pin-signal')).toBe(!!mark);
      expect(toggle().querySelector('[data-pin-status]')?.getAttribute('data-pin-status')).toBe(mark);
    }
  });

  it('creates a folder from the keyboard, validates input and keeps drafts, duplicate views and order', async () => {
    await mount();
    const tabs = names();
    expect(tabs.filter((tab) => tab?.startsWith('Beta'))).toHaveLength(2);
    await key(recent(1), 'F10', { shiftKey: true });
    await click(action('pin-folder'));
    expect(node('#pin-folder-project').textContent).toBe(workspace);
    expect(document.activeElement).toBe(field());
    await setName('Unsafe\u202ename');
    expect(confirm().disabled).toBe(true);
    expect(node('#pin-folder-error').textContent).toContain('control');
    await key(field(), 'Enter');
    expect(folders()).toBeUndefined();
    await setName('  Build  ');
    await key(field(), 'Enter', { isComposing: true });
    expect(folders()).toBeUndefined();
    await key(field(), 'Enter');
    expect(folders()).toEqual([{ ...group, id: 'pins-1', members: [member(1)] }]);
    expect(visible()).toEqual([id(1)]);
    await organize(0);
    await setName('build');
    expect(confirm().disabled).toBe(true);
    await destination('to:pins-1');
    await click(confirm());
    expect(folders()?.[0]?.members).toEqual([member(1), member(0)]);
    expect(visible()).toEqual([id(0), id(1)]);
    expect(loadSessionState().pinned).toEqual(pinned);
    expect(names()).toEqual(tabs);
    expect(draft()).toBe('Keep my draft');
    expect(forbidden()).toEqual([]);
  });

  it('persists collapse with active, running and unmuted unread summaries through reload', async () => {
    await mount({ running: 1, folders: [group] });
    expect(toggle().getAttribute('aria-description')).toBe('3 pinned chats · Current chat · 1 running · 1 unread');
    expect(toggle().getAttribute('aria-expanded')).toBe('true');
    await click(toggle());
    expect(visible()).toEqual([id(0), id(1)]);
    expect(folders()).toEqual([{ ...group, collapsed: true }]);
    expect(recent(1).dataset.running).toBe('true');
    expect(recent(0).getAttribute('aria-current')).toBe('true');
    await reload();
    expect(toggle().getAttribute('aria-expanded')).toBe('false');
    expect(visible()).toEqual([id(0), id(1)]);
    await click(toggle());
    expect(visible()).toEqual([id(0), id(1), id(2)]);
    expect(recent(2).dataset.unread).toBe('true');
    expect(folders()).toEqual([group]);
    expect(draft()).toBe('Keep my draft');
    expect(forbidden()).toEqual([]);
  });

  it('keeps an entire running worker branch reachable when a pin folder is folded', async () => {
    const { worker, leaf } = await mount({ worker: true, folders: [{ ...group, collapsed: true }] });
    expect(visible()).toEqual([id(0), id(1), worker.id, leaf.id]);
    const row = node('.session-row[data-session-id="' + leaf.id + '"]');
    expect(row.dataset.workerDepth).toBe('2');
    await context(row);
    expect(document.querySelector('[data-session-action="pin-folder"]')).toBeNull();
    expect(forbidden()).toEqual([]);
  });

  it('cancels, renames and undoes without changing pin membership or invoking the backend', async () => {
    await mount({ folders: [group] });
    await key(toggle(), 'F10', { shiftKey: true });
    await click(item('pin-rename'));
    expect(field().value).toBe('Build');
    await setName('Cancelled');
    await key(field(), 'Escape');
    expect(folders()).toEqual([group]);
    expect(document.querySelector('.pin-folder-dialog')).toBeNull();
    await click(node('.pin-folder-heading .tab-section-menu'));
    await click(item('pin-rename'));
    await setName('Review');
    await click(confirm());
    expect(toggle().getAttribute('aria-label')).toContain('Review');
    expect(folders()).toEqual([{ ...group, name: 'Review' }]);
    await click(undo());
    expect(folders()).toEqual([group]);
    expect(recent(1).dataset.muted).toBe('true');
    expect(forbidden()).toEqual([]);
  });

  it('ungroups all pins reversibly, removes individual memberships and prunes only on explicit unpin', async () => {
    await mount({ folders: [group] });
    await context(toggle());
    await click(item('pin-dissolve'));
    expect(folders()).toBeUndefined();
    expect(loadSessionState().pinned).toEqual(pinned);
    await click(undo());
    expect(folders()).toEqual([group]);
    await organize(1);
    expect(confirm().disabled).toBe(true);
    await destination('loose');
    await click(confirm());
    expect(loadSessionState().pinned).toEqual(pinned);
    expect(folders()).toEqual([{ ...group, members: [member(0), member(2)] }]);
    await context(recent(0));
    await click(action('pin'));
    expect(folders()).toEqual([{ ...group, members: [member(2)] }]);
    await click(undo());
    expect(document.body.textContent).toContain('Undo is unavailable');
    await context(recent(2));
    await click(action('pin'));
    expect(folders()).toBeUndefined();
    expect(loadSessionState().pinned).toEqual([id(1), id(3)]);
    expect(forbidden()).toEqual([]);
  });

  it.each(['partial', 'stale', 'conflicting'] as const)('protects missing, replaced or disputed owners (%s)', async (reason) => {
    await mount({ folders: [group], [reason]: true });
    expect(visible()).toEqual([id(0), id(2)]);
    await context(toggle());
    expect(item('pin-rename').matches(':disabled,[aria-disabled=true]')).toBe(true);
    expect(item('pin-dissolve').matches(':disabled,[aria-disabled=true]')).toBe(true);
    await key(item('pin-rename'), 'Escape');
    await organize(3);
    expect(document.querySelector('.pin-folder-dialog select')).toBeNull();
    await key(field(), 'Escape');
    expect(folders()).toEqual([group]);
    expect(forbidden()).toEqual([]);
  });

  it.each(['accept', 'reject', 'changed'] as const)('only retires the original membership on a confirmed move (%s)', async (move) => {
    await mount({ folders: [group], move });
    await context(recent(1));
    await click(action('move'));
    const button = node<HTMLButtonElement>('[data-testid="move-session-confirm"]');
    expect(button.disabled).toBe(false);
    expect(folders()).toEqual([group]);
    await click(button);
    expect(invoke).toHaveBeenCalledWith('move_session', {
      sessionId: id(1), workspacePath: '/other', reviewId: 'review',
    });
    const expected = move === 'changed' ? { ...group, name: 'Newer', members: [member(0)] }
      : move === 'accept' ? { ...group, members: [member(0), member(2)] } : group;
    expect(folders()).toEqual([expected]);
    expect(loadSessionState().pinned).toEqual(pinned);
    expect(draft()).toBe('Keep my draft');
    expect(forbidden()).toEqual([]);
  });

  it('preserves inactive folders and excludes foreign labels and members from local organization', async () => {
    const foreign = { ...group, name: 'Private remote', workspace: '/other' };
    await mount({ folders: [foreign] });
    expect(document.querySelector('.pin-folder-heading')).toBeNull();
    await organize(1);
    expect(document.body.textContent).not.toContain(foreign.name);
    await setName('Local');
    await click(confirm());
    expect(folders()?.[0]).toEqual(foreign);
    expect(visible()).toEqual([id(1)]);
    await reload();
    expect(document.body.textContent).not.toContain(foreign.name);
    expect(folders()?.[0]).toEqual(foreign);
    expect(visible()).toEqual([id(1)]);
    expect(forbidden()).toEqual([]);
  });

  it('ignores organization in the top layout while retaining existing folder state', async () => {
    await mount({ folders: [group], top: true });
    expect(document.querySelector('.pin-folder-heading')).toBeNull();
    await context(node('[role=tab][data-tab-id=Alpha]'));
    expect(document.querySelector('[data-session-action="pin-folder"]')).toBeNull();
    expect(folders()).toEqual([group]);
    expect(forbidden()).toEqual([]);
  });

  it('rejects a late edit, adopts newer pins and dismisses stale dialogs on a storage event', async () => {
    await mount({ folders: [group] });
    await organize(3);
    await setName('New');
    const external = { ...group, name: 'External' };
    localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ pinned, pinFolders: [external] }));
    await click(confirm());
    expect(folders()).toEqual([external]);
    expect(toggle().textContent).toContain('External');
    expect(document.body.textContent).toContain('Pins changed in another window');
    await organize(3);
    localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ pinned: [id(1), id(2)] }));
    await act(async () => {
      window.dispatchEvent(new StorageEvent('storage', { key: SESSION_STATE_STORAGE_KEY }));
    });
    expect(document.querySelector('.pin-folder-dialog')).toBeNull();
    expect(document.querySelector('.pin-folder-heading')).toBeNull();
    expect(loadSessionState().pinned).toEqual([id(1), id(2)]);
    expect(draft()).toBe('Keep my draft');
    expect(forbidden()).toEqual([]);
  });

  it('retains verified groups through an unreadable storage event until the key is genuinely cleared', async () => {
    await mount({ folders: [group] });
    const sync = () => act(async () => {
      window.dispatchEvent(new StorageEvent('storage', { key: SESSION_STATE_STORAGE_KEY }));
    });
    localStorage.setItem(SESSION_STATE_STORAGE_KEY, '{');
    await sync();
    expect(visible()).toEqual([id(0), id(1), id(2)]);
    await click(toggle());
    expect(toggle().getAttribute('aria-expanded')).toBe('true');
    expect(localStorage.getItem(SESSION_STATE_STORAGE_KEY)).toBe('{');
    localStorage.removeItem(SESSION_STATE_STORAGE_KEY);
    await sync();
    expect(document.querySelector('.pin-folder-heading')).toBeNull();
    expect(draft()).toBe('Keep my draft');
    expect(forbidden()).toEqual([]);
  });

  it('leaves earlier organization intact and tells the user when storage refuses a change', async () => {
    await mount({ folders: [group] });
    await organize(3);
    await setName('Lost write');
    const setItem = Storage.prototype.setItem;
    vi.spyOn(Storage.prototype, 'setItem').mockImplementation(function (this: Storage, key, value) {
      if (key === SESSION_STATE_STORAGE_KEY) throw new Error('quota');
      setItem.call(this, key, value);
    });
    await click(confirm());
    expect(folders()).toEqual([group]);
    expect(document.body.textContent).toContain('Could not save pinned chats');
    expect(document.body.textContent).not.toContain('Lost write');
    expect(visible()).toEqual([id(0), id(1), id(2)]);
    expect(forbidden()).toEqual([]);
  });
});

const sidebarRows = () => [...document.querySelectorAll<HTMLElement>('.session-list .session-row')];
const sidebarIds = () => sidebarRows().map((row) => row.dataset.sessionId);
const storedOrder = () => loadSessionState().pinOrder?.map((entry) => entry.id);

function placePins() {
  const list = node('.session-list');
  list.getBoundingClientRect = () => new DOMRect(0, 0, 180, 300);
  for (const row of sidebarRows()) {
    row.getBoundingClientRect = () => new DOMRect(4, sidebarRows().indexOf(row) * 30, 160, 28);
  }
  return list;
}

function pinPointer(target: EventTarget, type: string, y: number, options: PointerEventInit = {}) {
  return act(async () => {
    const event = new MouseEvent(type, {
      bubbles: true, cancelable: true, buttons: type === 'pointerup' ? 0 : 1, clientX: 30, clientY: y, ...options,
    });
    Object.assign(event, { pointerId: options.pointerId ?? 1, isPrimary: true, pointerType: options.pointerType ?? 'mouse' });
    target.dispatchEvent(event);
  });
}

const syntheticClick = (el: HTMLElement) => act(async () => {
  el.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true, detail: 1 }));
});

describe('sidebar pin gestures', () => {
  it('moves a running pin from the keyboard menu, restores focus, persists and resets to newest first', async () => {
    await mount({ running: 1 });
    const before = names();
    expect(storedOrder()).toBeUndefined();
    await key(recent(0), 'F10', { shiftKey: true });
    expect(action('pin-up').matches(':disabled')).toBe(true);
    expect(document.querySelector('[data-session-action=pin-newest]')).toBeNull();
    await click(action('pin-down'));
    expect(document.activeElement).toBe(recent(0));
    expect(sidebarIds()).toEqual([id(1), id(0), id(2), id(3)]);
    expect(storedOrder()).toEqual(sidebarIds());
    expect(loadSessionState().pinned).toEqual(pinned);
    expect(recent(1).dataset.running).toBe('true');
    expect(recent(1).dataset.muted).toBe('true');
    expect(recent(2).dataset.unread).toBe('true');
    expect(node('.session-list [aria-live=polite]').textContent).toContain('position 2 of 4');
    await reload();
    expect(storedOrder()).toEqual(sidebarIds());
    await click(node('.session-row-wrap[data-session-id="' + id(3) + '"] .session-row-actions'));
    expect(action('pin-down').matches(':disabled')).toBe(true);
    await click(action('pin-up'));
    expect(sidebarIds()).toEqual([id(1), id(0), id(3), id(2)]);
    await context(recent(0));
    await click(action('pin-newest'));
    expect(sidebarIds()).toEqual([id(0), id(1), id(2), id(3)]);
    expect(storedOrder()).toBeUndefined();
    expect(loadSessionState().pinned).toEqual(pinned);
    expect(names()).toEqual(before);
    expect(draft()).toBe('Keep my draft');
    expect(forbidden()).toEqual([]);
  });

  it('scrolls past the vertical edge only while held, preserving the pin order on an outside release', async () => {
    await mount({ running: 1 });
    const list = placePins();
    const before = sidebarIds();
    list.getBoundingClientRect = () => new DOMRect(10, 10, 180, 70);
    Object.defineProperties(list, {
      clientHeight: { value: 70 }, offsetHeight: { value: 70 }, scrollHeight: { value: 120 },
    });
    sidebarRows().forEach((row, i) => {
      row.getBoundingClientRect = () => new DOMRect(14, 10 + i * 30 - list.scrollTop, 160, 28);
    });
    const frames = new Map<number, FrameRequestCallback>();
    let next = 0;
    vi.spyOn(window, 'requestAnimationFrame').mockImplementation(callback => {
      frames.set(++next, callback);
      return next;
    });
    vi.spyOn(window, 'cancelAnimationFrame').mockImplementation(id => { frames.delete(id); });
    await pinPointer(recent(1), 'pointerdown', 52);
    await pinPointer(list, 'pointermove', 90);
    expect(list.dataset.pinDragging).toBe('none');
    expect(list.querySelector('[data-pin-drop]')).toBeNull();
    expect(frames.size).toBe(1);
    const tick = [...frames.values()][0]!;
    frames.clear();
    act(() => tick(16));
    expect(list.scrollTop).toBeGreaterThan(0);
    expect(list.scrollLeft).toBe(0);
    expect(frames.size).toBe(1);
    const late = [...frames.values()][0]!;
    const held = list.scrollTop;
    await pinPointer(list, 'pointerup', 90);
    act(() => late(32));
    expect(frames.size).toBe(0);
    expect(list.scrollTop).toBe(held);
    expect(sidebarIds()).toEqual(before);
    expect(storedOrder()).toBeUndefined();
    expect(draft()).toBe('Keep my draft');
    expect(forbidden()).toEqual([]);
  });

  it('requires a deliberate drag, commits only on release, and consumes one pointer click without losing the draft', async () => {
    await mount({ running: 1 });
    const list = placePins();
    const input = node<HTMLTextAreaElement>('textarea');
    await act(async () => { input.focus(); input.setSelectionRange(2, 7); });
    const before = names();
    await pinPointer(recent(1), 'pointerdown', 44);
    await pinPointer(list, 'pointermove', 47);
    expect(list.dataset.pinDragging).toBeUndefined();
    await pinPointer(list, 'pointermove', 101);
    expect(list.dataset.pinDragging).toBe('move');
    expect(recent(1).parentElement?.dataset.movingPin).toBe('true');
    expect(recent(3).parentElement?.dataset.pinDrop).toBe('below');
    expect(storedOrder()).toBeUndefined();
    expect(sidebarIds()).toEqual([id(0), id(1), id(2), id(3)]);
    await pinPointer(list, 'pointerup', 101);
    await syntheticClick(recent(1));
    expect(sidebarIds()).toEqual([id(0), id(2), id(3), id(1)]);
    expect(storedOrder()).toEqual(sidebarIds());
    expect(names()).toEqual(before);
    expect(document.activeElement).toBe(input);
    expect([input.selectionStart, input.selectionEnd]).toEqual([2, 7]);
    expect(draft()).toBe('Keep my draft');
    expect(forbidden()).toEqual([]);
    await key(recent(1), 'ContextMenu');
    expect(action('pin-down').matches(':disabled')).toBe(true);
  });

  it('reorders inside the folder, keeping an active worker chain intact and refusing a folder boundary', async () => {
    const { worker, leaf } = await mount({ folders: [group], worker: true });
    const list = placePins();
    expect(recent(3).dataset.pinMove).toBeUndefined();
    expect(sidebarRows()[2]?.dataset.pinMove).toBeUndefined();
    await pinPointer(recent(0), 'pointerdown', 14);
    await pinPointer(list, 'pointermove', 164);
    expect(list.dataset.pinDragging).toBe('none');
    await pinPointer(list, 'pointerup', 164);
    expect(storedOrder()).toBeUndefined();
    await pinPointer(recent(0), 'pointerdown', 14);
    await pinPointer(list, 'pointermove', 44);
    expect(sidebarRows()[3]?.parentElement?.dataset.pinDrop).toBe('below');
    await pinPointer(list, 'pointerup', 44);
    expect(visible()).toEqual([id(1), worker.id, leaf.id, id(0), id(2)]);
    expect(storedOrder()).toEqual([id(1), id(0), id(2)]);
    expect(folders()).toEqual([group]);
    await click(toggle());
    expect(visible()).toEqual([id(1), worker.id, leaf.id, id(0)]);
    await context(recent(0));
    expect(document.querySelector('[data-session-action=pin-up]')).toBeNull();
    await key(action('pin-folder'), 'Escape');
    await click(toggle());
    expect(visible()).toEqual([id(1), worker.id, leaf.id, id(0), id(2)]);
    expect(forbidden()).toEqual([]);
  });

  it.each(['escape', 'blur', 'outside', 'removed', 'pointercancel', 'lostpointercapture', 'modifier', 'menu'])(
    'cancels an interrupted gesture and does not open the underlying chat (%s)', async (reason) => {
      await mount();
      const list = placePins();
      await pinPointer(recent(1), 'pointerdown', 45);
      await pinPointer(list, 'pointermove', 105);
      expect(list.dataset.pinDragging).toBe('move');
      if (reason === 'escape') await key(window, 'Escape');
      if (reason === 'blur') await act(async () => { window.dispatchEvent(new Event('blur')); });
      if (reason === 'pointercancel' || reason === 'lostpointercapture') await pinPointer(list, reason, 105);
      if (reason === 'modifier') await pinPointer(list, 'pointermove', 105, { shiftKey: true });
      if (reason === 'menu') await context(recent(2));
      if (reason === 'removed') {
        localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ pinned: [id(0), id(1), id(3)] }));
        await act(async () => { window.dispatchEvent(new StorageEvent('storage', { key: SESSION_STATE_STORAGE_KEY })); });
      }
      await pinPointer(list, 'pointerup', 105, { clientX: reason === 'outside' ? 300 : 40 });
      await syntheticClick(recent(1));
      expect(list.dataset.pinDragging).toBeUndefined();
      expect(document.querySelector('[data-moving-pin],[data-pin-drop]')).toBeNull();
      expect(storedOrder()).toBeUndefined();
      expect(loadSessionState().pinned).toEqual(reason === 'removed' ? [id(0), id(1), id(3)] : pinned);
      expect(forbidden()).toEqual([]);
    },
  );

  it('leaves row scrolling and modifiers alone, with a separate touch threshold on the pin handle', async () => {
    await mount();
    const list = placePins();
    const touch = { pointerType: 'touch' };
    for (const ignored of [touch, { metaKey: true }, { shiftKey: true }, { ctrlKey: true }, { altKey: true },
      { button: 1 }, { button: 2 }]) {
      await pinPointer(recent(2), 'pointerdown', 72, ignored);
      await pinPointer(list, 'pointermove', 14);
      expect(list.dataset.pinDragging).toBeUndefined();
      await pinPointer(list, 'pointerup', 14);
    }
    expect(storedOrder()).toBeUndefined();
    await pinPointer(recent(2).querySelector('.session-row-pin')!, 'pointerdown', 72, touch);
    await pinPointer(list, 'pointermove', 65, touch);
    expect(list.dataset.pinDragging).toBeUndefined();
    await pinPointer(list, 'pointermove', 14, touch);
    expect(recent(0).parentElement?.dataset.pinDrop).toBe('above');
    await pinPointer(list, 'pointerup', 14, touch);
    expect(sidebarIds()).toEqual([id(2), id(0), id(1), id(3)]);
    expect(forbidden()).toEqual([]);
  });

  it('never commits over a newer order written between lift and release', async () => {
    await mount();
    const list = placePins();
    await pinPointer(recent(1), 'pointerdown', 45);
    await pinPointer(list, 'pointermove', 105);
    const external = [2, 0, 3, 1].map((i) => ({ workspace, ...member(i) }));
    localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ pinned, pinOrder: external }));
    await pinPointer(list, 'pointerup', 105);
    expect(loadSessionState().pinOrder).toEqual(external);
    expect(sidebarIds()).toEqual(external.map((entry) => entry.id));
    expect(document.body.textContent).toContain('Pins changed in another window');
    expect(forbidden()).toEqual([]);
  });

  it('retains the previous order on storage failure or temporarily hidden folder members', async () => {
    await mount({ folders: [group], partial: true });
    expect(recent(0).dataset.pinMove).toBeUndefined();
    await context(recent(0));
    expect(document.querySelector('[data-session-action=pin-down]')).toBeNull();
    await key(action('pin-folder'), 'Escape');
    localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ pinned }));
    await act(async () => { window.dispatchEvent(new StorageEvent('storage', { key: SESSION_STATE_STORAGE_KEY })); });
    const setItem = Storage.prototype.setItem;
    vi.spyOn(Storage.prototype, 'setItem').mockImplementation(function (this: Storage, key, value) {
      if (key === SESSION_STATE_STORAGE_KEY) throw new Error('quota');
      setItem.call(this, key, value);
    });
    await context(recent(3));
    await click(action('pin-up'));
    expect(storedOrder()).toBeUndefined();
    expect(sidebarIds()).toEqual([id(0), id(2), id(3)]);
    expect(document.body.textContent).toContain('Could not save pinned chats');
    expect(forbidden()).toEqual([]);
  });
});

describe('pin order ownership after navigation', () => {
  it.each(['accept', 'reject', 'changed'] as const)('handles a background move without touching unrelated ranks (%s)', async (move) => {
    await mount({ move });
    await context(recent(1));
    await click(action('pin-down'));
    const ordered = [id(0), id(2), id(1), id(3)];
    expect(storedOrder()).toEqual(ordered);
    await context(recent(1));
    await click(action('move'));
    await click(node('[data-testid="move-session-confirm"]'));
    expect(storedOrder()).toEqual(move === 'accept' ? ordered.filter((value) => value !== id(1)) :
      move === 'reject' ? ordered : undefined);
    expect(loadSessionState().pinned).toEqual(pinned);
    expect(forbidden()).toEqual([]);
  });

  it('does not move an inactive project or a pin with an older creation timestamp', async () => {
    await mount();
    const foreign = [2, 1].map((i) => ({ ...member(i), workspace: '/other' }));
    const stale = { ...member(1), workspace, createdAt: NOW - 1 };
    localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ pinned, pinOrder: [stale, ...foreign] }));
    await act(async () => { window.dispatchEvent(new StorageEvent('storage', { key: SESSION_STATE_STORAGE_KEY })); });
    await context(recent(1));
    expect(document.querySelector('[data-session-action=pin-up]')).toBeNull();
    await key(action('pin'), 'Escape');
    await context(recent(2));
    await click(action('pin-down'));
    expect(sidebarIds()).toEqual([id(0), id(1), id(3), id(2)]);
    expect(loadSessionState().pinOrder).toEqual([stale, ...foreign, { ...member(3), workspace }, { ...member(2), workspace }]);
    expect(forbidden()).toEqual([]);
  });
});

describe('choosing pin folder colors', () => {
  const radio = (color: string) => node<HTMLInputElement>('.pin-color-picker [value="' + color + '"]');
  const edit = async () => {
    await key(toggle(), 'F10', { shiftKey: true });
    await click(item('pin-rename'));
  };

  it('creates with an optional named choice, cancels safely and restores the default with one reversible edit', async () => {
    await mount();
    await organize(1);
    expect(node('.pin-color-picker legend').textContent).toBe('Folder color');
    expect(radio('neutral').checked).toBe(true);
    expect(document.querySelectorAll('.pin-color-picker label')).toHaveLength(5);
    await setName('Review');
    await click(radio('blue'));
    expect(radio('blue').checked).toBe(true);
    await click(confirm());
    expect(folders()?.[0]).toMatchObject({ name: 'Review', color: 'blue' });
    expect(toggle().getAttribute('aria-description')).toContain('Blue folder');
    await reload();
    await edit();
    expect(radio('blue').checked).toBe(true);
    expect(confirm().disabled).toBe(true);
    await click(radio('amber'));
    expect(confirm().disabled).toBe(false);
    await key(radio('amber'), 'Escape');
    expect(folders()?.[0]?.color).toBe('blue');
    await edit();
    await click(radio('neutral'));
    await click(confirm());
    expect(folders()?.[0]).not.toHaveProperty('color');
    expect(toggle().parentElement?.dataset.pinColor).toBeUndefined();
    await click(undo());
    expect(toggle().parentElement?.dataset.pinColor).toBe('blue');
    expect(draft()).toBe('Keep my draft');
    expect(forbidden()).toEqual([]);
  });

  it('preserves customized order, duplicate tabs and membership across a combined rename and color edit', async () => {
    await mount({ folders: [group] });
    await context(recent(0));
    await click(action('pin-down'));
    const order = storedOrder();
    const views = names();
    await edit();
    await setName('Final');
    await click(radio('green'));
    await key(field(), 'Enter');
    expect(folders()).toEqual([{ ...group, name: 'Final', color: 'green' }]);
    expect(toggle().parentElement?.dataset.pinColor).toBe('green');
    expect(storedOrder()).toEqual(order);
    await click(undo());
    expect(folders()).toEqual([group]);
    expect(storedOrder()).toEqual(order);
    expect(names()).toEqual(views);
    expect(forbidden()).toEqual([]);
  });

  it('will not overwrite another window’s color-only edit or replay its obsolete Undo', async () => {
    await mount({ folders: [group] });
    await edit();
    await click(radio('amber'));
    const elsewhere = { ...group, color: 'rose' };
    localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ pinned, pinFolders: [elsewhere] }));
    await click(confirm());
    expect(folders()).toEqual([elsewhere]);
    expect(toggle().parentElement?.dataset.pinColor).toBe('rose');
    expect(document.body.textContent).toContain('Pins changed in another window');
    await edit();
    await click(radio('blue'));
    await click(confirm());
    const external = { ...group, color: 'green' };
    localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ pinned, pinFolders: [external] }));
    await act(async () => { window.dispatchEvent(new StorageEvent('storage', { key: SESSION_STATE_STORAGE_KEY })); });
    await click(undo());
    expect(folders()).toEqual([external]);
    expect(toggle().parentElement?.dataset.pinColor).toBe('green');
    expect(document.body.textContent).toContain('Undo is unavailable');
    expect(forbidden()).toEqual([]);
  });
});
