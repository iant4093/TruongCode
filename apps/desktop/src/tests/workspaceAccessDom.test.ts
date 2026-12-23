// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { AgentEvent, PermissionAction, WorkspaceSnapshot } from '../contract';
import { loadAccessModes, saveAccessModes } from '../lib/accessMode';
import { LEGACY_PREFS_STORAGE_KEY, loadPreferences, PREFS_STORAGE_KEY } from '../lib/preferences';
import { loadWorkspaceDrafts } from '../lib/workspaceDrafts';
import { session, snapshot, userMessage, SESSION_ID_2, CHILD_SESSION_ID } from './fixtures';

const host = vi.hoisted(() => ({
  invoke: vi.fn(),
  emit: null as null | ((event: { payload: AgentEvent }) => void),
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: host.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, receive: typeof host.emit) => {
    if (name === 'agent-event') host.emit = receive;
    return () => {};
  },
}));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));

const local = '/work/alpha';
const elsewhere = '/other/alpha';
const primary = session();
const secondary = session({ id: SESSION_ID_2, title: 'Second' });
const child = session({ id: CHILD_SESSION_ID, parent_id: secondary.id });
const sessions = [primary, secondary, child];
const originalScroll = Element.prototype.scrollIntoView;
let container: HTMLElement;
let root: Root;

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  Element.prototype.scrollIntoView = vi.fn();
  localStorage.clear();
  host.invoke.mockReset();
  host.emit = null;
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});

const get = (selector: string) => container.querySelector<HTMLElement>(selector)!;
const click = (selector: string) => act(async () => get(selector).click());
const calls = (cmd: string) => host.invoke.mock.calls.filter(([name]) => name === cmd);
const replies = () => calls('reply_permission');
const modal = () => get('.workspace-access-dialog');
const status = () => get('.workspace-access-status');
const command = () => get('.palette-command-row[aria-label="Workspace auto-accept…"]');
const activeMode = () => get('.composer-access-trigger')?.dataset.accessMode;
const press = (key: string, shortcut = true) => act(async () => {
  window.dispatchEvent(new KeyboardEvent('keydown', {
    key, code: shortcut ? 'Key' + key.toUpperCase() : key,
    ctrlKey: shortcut, shiftKey: shortcut, bubbles: true, cancelable: true,
  }));
});
const emit = (payload: AgentEvent) => act(async () => host.emit?.({ payload }));
const running = (target = secondary) => emit({
  type: 'session_handoff', workspace_path: local, session_id: target.id,
  source_session_id: target === secondary ? primary.id : secondary.id,
  title: target.title, mode: target.mode, model_id: target.model_id, prompt: 'Start now', created_at: 10,
});
const ask = (id: string, session_id = primary.id, action: PermissionAction = 'shell', target = 'test') =>
  emit({ type: 'permission_requested', request: { id, session_id, action, target } });

async function mount(overrides: Partial<WorkspaceSnapshot> = {}) {
  let current = snapshot({ workspace_path: local, sessions, session: primary,
    messages: [userMessage('prompt', 'Keep this chat', 1)], ...overrides });
  host.invoke.mockImplementation(async (name: string, args) => {
    switch (name) {
      case 'bootstrap': return current;
      case 'reply_permission': return true;
      case 'open_workspace':
        current = snapshot({ workspace_path: args.path, sessions: [], session: null });
        return current;
      case 'list_projects':
        return [local, elsewhere].map((path) => ({ path, name: 'alpha', session_count: 2, updated_at: 30 }));
      case 'get_home_overview': return { workspace_path: current.workspace_path, projects: [], sessions: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'pending_questions':
      case 'pending_secret_requests':
      case 'list_empty_sessions': return [];
      default: throw new Error('Unexpected native command ' + name);
    }
  });
  await act(async () => root.render(createElement(App)));
}

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  Element.prototype.scrollIntoView = originalScroll;
  localStorage.clear();
  vi.unstubAllGlobals();
  for (const name of ['send_prompt', 'send_prompt_to_session', 'run_session_shell', 'cancel_turn', 'set_permission']) {
    expect(calls(name)).toEqual([]);
  }
});

const option = (index: number) => click('.workspace-access-options button:nth-child(' + index + ')');
async function open(fromMenu = false) {
  if (fromMenu) {
    await click('.composer-access-trigger');
    await click('.workspace-access-menu');
    expect(get('.composer-access-menu')).toBeNull();
  } else {
    await press('k');
    expect(command()?.hasAttribute('aria-disabled')).toBe(false);
    await act(async () => command().click());
  }
  expect(modal()?.getAttribute('role')).toBe('dialog');
  expect(modal()?.querySelector('#workspace-access-path')?.textContent).toBe(local);
  expect(document.activeElement?.textContent).toBe('Cancel');
}
async function review() {
  await option(3);
  expect(modal()?.getAttribute('role')).toBe('alertdialog');
  expect(modal()?.textContent).toContain(local);
  expect(modal()?.textContent).toContain('run shell commands');
  expect(modal()?.textContent).toContain('one-time');
  expect(document.activeElement?.textContent).toBe('Cancel');
}
async function enable() {
  await open();
  await review();
  await click('.workspace-access-dialog .button-primary');
  expect(status()?.textContent).toContain('Accept all');
}

it('requires separate confirmation from either entry point and never saves workspace trust', async () => {
  await mount({ session: null, messages: [] });
  await open(true);
  await review();
  await press('a');
  expect(loadPreferences().autoAcceptPermissions).toBe(false);
  await press('Escape', false);
  expect(modal()).toBeNull();
  expect(status()).toBeNull();
  expect(activeMode()).toBe('ask');
  await enable();
  expect(activeMode()).toBe('acceptAll');
  expect(loadPreferences().autoAcceptPermissions).toBe(false);
  expect(loadAccessModes()).toEqual({});
  expect(loadWorkspaceDrafts().entries).toEqual([]);
  expect(get('[data-testid="sidebar-new-thread-draft-row"]')).toBeNull();
  await click('.workspace-access-status');
  await option(1);
  expect(status()).toBeNull();
  expect(activeMode()).toBe('ask');
  expect(replies()).toEqual([]);
});

const announcePreferences = (value: string | null, key: string | null = PREFS_STORAGE_KEY) => act(async () => {
  window.dispatchEvent(new StorageEvent('storage', { key, newValue: value, storageArea: localStorage }));
});

it('narrows the global fallback immediately and discards a now-stale workspace confirmation', async () => {
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ autoAcceptPermissions: true }));
  await mount();
  expect(activeMode()).toBe('acceptAll');
  await open();
  await review();
  const latest = JSON.stringify({ ...loadPreferences(), autoAcceptPermissions: false });
  localStorage.setItem(PREFS_STORAGE_KEY, latest);
  await announcePreferences(latest);
  expect(modal()).toBeNull();
  expect(activeMode()).toBe('ask');
  const other = JSON.stringify({ ...loadPreferences(), autoAcceptPermissions: true });
  localStorage.setItem(PREFS_STORAGE_KEY, other);
  await announcePreferences(other);
  expect(activeMode()).toBe('ask');
  await ask('later');
  expect(replies()).toEqual([]);
  expect(get('.permission-target')?.textContent).toBe('test');
});

it('checks the stored grant before answering a request that arrives before the storage event', async () => {
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ autoAcceptPermissions: true }));
  await mount();
  expect(activeMode()).toBe('acceptAll');
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ ...loadPreferences(), autoAcceptPermissions: false }));
  await ask('before-event');
  expect(activeMode()).toBe('ask');
  expect(replies()).toEqual([]);
  expect(get('.permission-target')?.textContent).toBe('test');
});

it.each(['clear', 'remove', 'corrupt', 'replaced'])('does not restore an old global grant after %s', async kind => {
  const enabled = JSON.stringify({ autoAcceptPermissions: true });
  localStorage.setItem(PREFS_STORAGE_KEY, enabled);
  localStorage.setItem(LEGACY_PREFS_STORAGE_KEY, enabled);
  await mount();
  const value = kind === 'corrupt' ? '{' : kind === 'replaced' ? '{"autoAcceptPermissions":false}' : null;
  if (kind === 'clear') localStorage.clear();
  else if (kind === 'remove') localStorage.removeItem(PREFS_STORAGE_KEY);
  else if (kind === 'corrupt') localStorage.setItem(PREFS_STORAGE_KEY, '{');
  const stored = localStorage.getItem(PREFS_STORAGE_KEY);
  await announcePreferences(value, kind === 'clear' ? null : PREFS_STORAGE_KEY);
  expect(activeMode()).toBe('ask');
  expect(localStorage.getItem(PREFS_STORAGE_KEY)).toBe(stored);
  await ask('recheck');
  expect(replies()).toEqual([]);
});

it('retains the explicit chat choice and temporary workspace scope when the global fallback narrows', async () => {
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ autoAcceptPermissions: true }));
  saveAccessModes({ [primary.id]: 'acceptEdits' });
  await mount();
  await enable();
  const latest = JSON.stringify({ ...loadPreferences(), autoAcceptPermissions: false });
  localStorage.setItem(PREFS_STORAGE_KEY, latest);
  await announcePreferences(latest);
  expect(activeMode()).toBe('acceptEdits');
  expect(status().textContent).toContain('Accept all');
  expect(loadAccessModes()).toEqual({ [primary.id]: 'acceptEdits' });
  await running();
  await ask('background', child.id);
  expect(replies()).toEqual([['reply_permission', { requestId: 'background', decision: 'allow', automatic: true }]]);
  expect(loadPreferences().autoAcceptPermissions).toBe(false);
});

it.each([true, false])('uses Ask on a failed global switch from %s and never announces success', async previous => {
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ autoAcceptPermissions: previous }));
  await mount();
  const write = vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => { throw new Error('private error'); });
  try {
    await press('a');
  } finally {
    write.mockRestore();
  }
  expect(container.textContent).toContain('Could not save the global default.');
  expect(container.textContent).not.toContain('Global default set to');
  expect(container.textContent).not.toContain('private error');
  expect(loadPreferences().autoAcceptPermissions).toBe(previous);
  expect(activeMode()).toBe('ask');
  await ask('after-failure');
  expect(replies()).toEqual([]);
});

it('keeps an explicit workspace Ask after a global change and reconfirms reset to global Accept all', async () => {
  await mount();
  await open();
  await option(2);
  await press('a');
  expect(loadPreferences().autoAcceptPermissions).toBe(true);
  expect(status().textContent).toContain('Ask');
  expect(activeMode()).toBe('ask');
  await open();
  await option(1);
  expect(modal().textContent).toContain('The global default is Accept all.');
  expect(activeMode()).toBe('ask');
  await click('.workspace-access-dialog .button-primary');
  expect(status()).toBeNull();
  expect(activeMode()).toBe('acceptAll');
  expect(loadPreferences().autoAcceptPermissions).toBe(true);
  expect(loadAccessModes()).toEqual({});
});

it('preserves a chat override while a verified background child inherits the temporary default', async () => {
  saveAccessModes({ [primary.id]: 'ask' });
  await mount();
  await enable();
  expect(activeMode()).toBe('ask');
  expect(status().textContent).toContain('Chat choice takes priority');
  await running();
  await ask('verified', child.id);
  expect(replies()).toEqual([['reply_permission', { requestId: 'verified', decision: 'allow', automatic: true }]]);
  expect(get('.permission-target')).toBeNull();
  await running(primary);
  await ask('manual');
  expect(replies()).toHaveLength(1);
  expect(get('.permission-target')?.textContent).toBe('test');
  expect(loadAccessModes()).toEqual({ [primary.id]: 'ask' });
});

it('allows explicit chat edit grants but keeps the workspace Ask above the global preference', async () => {
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ autoAcceptPermissions: true }));
  saveAccessModes({ [secondary.id]: 'acceptEdits' });
  await mount();
  await open();
  await option(2);
  await running();
  await ask('edit', child.id, 'edit');
  expect(replies()).toEqual([['reply_permission', { requestId: 'edit', decision: 'allow', automatic: true }]]);
  await running(primary);
  await ask('shell');
  expect(replies()).toHaveLength(1);
  expect(get('.permission-target')?.textContent).toBe('test');
});

it.each([
  ['subagent', 'session://worktree_list'],
  ['subagent', 'session://worktree_remove/review'],
  ['subagent', 'session://move/' + secondary.id + '/review'],
  ['subagent', 'session://rename/' + secondary.id],
  ['read', 'history://calls/previous'],
] as const)('requires individual approval for %s %s even with a workspace grant', async (action, target) => {
  await mount();
  await enable();
  await running(primary);
  await ask('manual', primary.id, action, target);
  expect(replies()).toEqual([]);
  expect(get('.permission-target')?.textContent).toContain(target);
  expect(get('[data-decision="allow_always"], [data-decision="accept-all"]')).toBeNull();
});

it.each([primary.id, 'unknown'])('does not auto-answer an unverified idle request for %s', async (id) => {
  await mount();
  await enable();
  await ask('idle', id);
  expect(replies()).toEqual([]);
  expect(get('.permission-target')?.textContent).toBe('test');
});

it('does not answer a manual command through the workspace grant', async () => {
  await mount();
  await enable();
  await press('x');
  expect(get('[aria-label="Local shell command"]')).not.toBeNull();
  await ask('manual-shell');
  expect(replies()).toEqual([]);
  expect(get('.permission-target')?.textContent).toBe('test');
  expect(get('[data-decision="allow_always"], [data-decision="accept-all"]')).toBeNull();
});

it('closes a stale confirmation if a turn starts and refuses changes while another chat runs', async () => {
  await mount();
  await open();
  await review();
  const stale = get('.workspace-access-dialog .button-primary');
  await running();
  expect(modal()).toBeNull();
  await act(async () => stale.click());
  expect(status()).toBeNull();
  await press('k');
  expect(command()?.getAttribute('aria-disabled')).toBe('true');
  await act(async () => command().click());
  expect(modal()).toBeNull();
  expect(activeMode()).toBe('ask');
  expect(replies()).toEqual([]);
});

it('yields to a live manual permission prompt and leaves the request untouched', async () => {
  await mount();
  await open();
  await review();
  await ask('new');
  expect(modal()).toBeNull();
  expect(get('.permission-target')?.textContent).toBe('test');
  expect(replies()).toEqual([]);
  expect(status()).toBeNull();
});

it('forgets the workspace choice across two same-named project folders and on return', async () => {
  await mount();
  await enable();
  for (const workspace of [elsewhere, local]) {
    await press('o');
    await click('.palette-project-row[data-path="' + workspace + '"]');
    expect(calls('open_workspace').at(-1)?.[1]).toEqual({ path: workspace });
    expect(status()).toBeNull();
    expect(activeMode()).toBe('ask');
  }
  expect(loadPreferences().autoAcceptPermissions).toBe(false);
  expect(replies()).toEqual([]);
});

it('refuses an unverified workspace path', async () => {
  await mount({ workspace_path: '../alpha' });
  await press('k');
  expect(command()?.getAttribute('aria-disabled')).toBe('true');
  expect(command()?.textContent).toContain('verified path');
  expect(replies()).toEqual([]);
});

it('never restores workspace grants from UI preferences or an arbitrary stored record', async () => {
  const forged = { workspace: local, enabled: true };
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ workspaceAccess: forged }));
  localStorage.setItem('workspaceAccess', JSON.stringify(forged));
  await mount();
  expect(activeMode()).toBe('ask');
  expect(status()).toBeNull();
  await running(primary);
  await ask('forged');
  expect(replies()).toEqual([]);
  expect(get('.permission-target')?.textContent).toBe('test');
});

it('respects a direct chat Accept all even under the workspace Ask setting', async () => {
  saveAccessModes({ [primary.id]: 'acceptAll' });
  await mount();
  await open(true);
  await option(2);
  expect(activeMode()).toBe('acceptAll');
  await running(primary);
  await ask('choice');
  expect(replies()).toEqual([['reply_permission', { requestId: 'choice', decision: 'allow', automatic: true }]]);
  expect(loadPreferences().autoAcceptPermissions).toBe(false);
});
