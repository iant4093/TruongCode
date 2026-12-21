// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { App } from '../App';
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
