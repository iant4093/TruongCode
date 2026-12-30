// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import { setFieldValue } from '../lib/fieldEdit';
import { loadPreferences, PREFS_STORAGE_KEY } from '../lib/preferences';
import { displayPrefs } from '../lib/settingsWindow';
import { snapshot, userMessage } from './fixtures';

const host = vi.hoisted(() => ({ invoke: vi.fn(), open: vi.fn(), sync: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({
  invoke: host.invoke,
  Channel: class { constructor(public onmessage: (value: unknown) => void) {} },
}));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));

let root: Root;
let container: HTMLDivElement;
const originalScroll = Element.prototype.scrollIntoView;
const one = (selector: string) => container.querySelector<HTMLElement>(selector)!;
const pop = '[aria-label="Open display settings in a new window"]';
const click = (selector: string) => act(async () => one(selector).click());
const action = (payload: unknown, index = -1) => act(async () =>
  host.open.mock.calls.at(index)![0].actions.onmessage(payload));
const key = (key: string, code: string) => act(async () => {
  window.dispatchEvent(new KeyboardEvent('keydown', { key, code, bubbles: true, cancelable: true, ctrlKey: true }));
});
const settings = async () => {
  await key(',', 'Comma');
  await act(async () => { await vi.dynamicImportSettled(); });
};
const wrap = '[aria-label="Wrap code blocks"]';

beforeEach(async () => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  Element.prototype.scrollIntoView = vi.fn();
  localStorage.clear();
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
    autoAcceptPermissions: false, hiddenModels: ['private-model'], sidebarVisible: true,
  }));
  host.open.mockReset().mockResolvedValue(undefined);
  host.sync.mockReset().mockResolvedValue(undefined);
  host.invoke.mockReset().mockImplementation(async (name: string, args) => {
    switch (name) {
      case 'bootstrap': return snapshot({ messages: [userMessage('m', 'Original chat', 1)] });
      case 'open_settings_window': return host.open(args);
      case 'sync_settings_window': return host.sync(args);
      case 'get_home_overview': return { workspace_path: '/work/demo', projects: [], sessions: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_empty_sessions':
      case 'list_projects':
      case 'pending_questions':
      case 'pending_secret_requests': return [];
      default: throw new Error('Unexpected native request ' + name);
    }
  });
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
  await act(async () => root.render(createElement(App)));
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  Element.prototype.scrollIntoView = originalScroll;
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  localStorage.clear();
  for (const name of ['send_prompt', 'reply_permission', 'set_permission', 'new_session',
    'set_permission_here', 'add_permission_rule', 'remove_permission_rule',
    'add_permission_rule_here', 'remove_permission_rule_here', 'preview_project_approvals', 'forget_project_approvals',
    'subscribe_settings_window', 'settings_window_control', 'settings_window_action']) {
    expect(host.invoke.mock.calls.some(([command]) => command === name)).toBe(false);
  }
});

it('pops out display settings from the keyboard while keeping a focused draft and a pending window intact', async () => {
  const field = one('.composer-input') as HTMLTextAreaElement;
  const open = (extra: KeyboardEventInit = {}) => act(async () => {
    field.dispatchEvent(new KeyboardEvent('keydown', { key: '<', code: 'Comma', ctrlKey: true,
      shiftKey: true, cancelable: true, bubbles: true, ...extra }));
  });
  await act(async () => { field.focus(); setFieldValue(field, 'Local draft', 4); });
  await open({ isComposing: true });
  await open({ keyCode: 229 });
  await open({ repeat: true });
  expect(host.open).not.toHaveBeenCalled();
  let done!: () => void;
  host.open.mockReturnValueOnce(new Promise<void>(r => { done = r; }));
  await open();
  await open();
  expect(host.open).toHaveBeenCalledOnce();
  expect(host.open.mock.calls[0][0].tab).toBe('appearance');
  await act(async () => done());
  expect(one('.composer-input')).toBe(field);
  expect(field.value).toBe('Local draft');
  expect(field.selectionStart).toBe(4);
});

it('opens the current page only on success and leaves the draft and any later page alone', async () => {
  const draft = 'My private draft';
  await act(async () => setFieldValue(one('.composer-input') as HTMLTextAreaElement, draft, draft.length));
  await settings();
  await click('#settings-tab-timeline');
  host.open.mockRejectedValueOnce('private host error');
  await click(pop);
  expect(one('#settings-tab-timeline').getAttribute('aria-selected')).toBe('true');
  expect(container.textContent).toContain('Could not open a separate settings window');
  expect(container.textContent).not.toContain('private host error');
  let finish!: () => void;
  host.open.mockReturnValueOnce(new Promise<void>((resolve) => { finish = resolve; }));
  await click(pop);
  expect((one(pop) as HTMLButtonElement).disabled).toBe(true);
  await click('#settings-tab-appearance');
  await act(async () => finish());
  expect(one('#settings-tab-appearance').getAttribute('aria-selected')).toBe('true');
  await click(pop);
  expect(host.open.mock.calls.map(([value]) => value.tab)).toEqual(['timeline', 'timeline', 'appearance']);
  expect((one('.composer-input') as HTMLTextAreaElement).value).toBe(draft);
  const last = host.open.mock.calls.at(-1)![0];
  expect(last.preferences).toEqual(displayPrefs(loadPreferences()));
  expect(JSON.stringify(last)).not.toContain('private');
  expect(last.preferences).not.toHaveProperty('openTabs');
});

it('cannot write or review permission rules from the detached display settings channel', async () => {
  await settings();
  await click(pop);
  const request = { workspace_path: '/work/demo', revision: '0'.repeat(64), action: 'shell', effect: 'allow' };
  const previous = loadPreferences();
  await action({ type: 'change', patch: { permission_revision: request.revision } });
  await action({ type: 'open', tab: 'permissions', request });
  for (const type of ['set_permission_here', 'add_permission_rule_here', 'remove_permission_rule_here',
    'preview_project_approvals', 'forget_project_approvals']) await action({ type, request });
  expect(one('#settings-tab-permissions')?.getAttribute('aria-selected')).not.toBe('true');
  expect(loadPreferences()).toEqual(previous);
  expect(JSON.stringify(host.open.mock.calls)).not.toContain('permission_revision');
});

it('keeps newer shortcuts, access state and unrecognized fields on a detached appearance edit', async () => {
  await settings();
  await click(pop);
  const previous = loadPreferences();
  const latest = {
    ...previous, autoAcceptPermissions: true,
    keymapOverrides: { commandPalette: [], futureRoute: ['F7'] }, future: 'private',
  };
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify(latest));
  await action({ type: 'change', patch: { zoom: 110 } });
  expect(JSON.parse(localStorage.getItem(PREFS_STORAGE_KEY)!)).toEqual({ ...latest, zoom: 110 });
  expect(one('.composer-access-trigger').dataset.accessMode).toBe('ask');
  expect(host.sync).toHaveBeenLastCalledWith({ preferences: { ...displayPrefs(previous), zoom: 110 } });
  expect(JSON.stringify(host.sync.mock.calls)).not.toMatch(/private|autoAcceptPermissions|commandPalette/);
});

it('keeps temporary appearance out of storage and the detached window, including a stale apply', async () => {
  await settings();
  await click('#settings-tab-appearance');
  const trigger = '[aria-label="Preview themes"]';
  const grid = '[aria-label="Theme preview"]';
  const data = document.documentElement.dataset;
  const before = loadPreferences();
  await click(trigger);
  await click(grid + ' [role=option]:last-child');
  expect(data.themePreset).toBe('warm');
  expect(loadPreferences()).toEqual(before);
  expect(host.sync).not.toHaveBeenCalled();
  const latest = { ...before, themePreset: 'graphite' as const };
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify(latest));
  await click('.theme-preview-actions button');
  expect(loadPreferences()).toEqual(latest);
  expect(data.themePreset).toBe('graphite');
  expect(one(grid)).toBeNull();
  await click(trigger);
  await click(grid + ' [role=option]:last-child');
  expect(data.themePreset).toBe('warm');
  await click(pop);
  expect(host.open.mock.calls.at(-1)![0].preferences).toEqual(displayPrefs(latest));
  expect(one(grid)).toBeNull();
  expect(data.themePreset).toBe('graphite');
  expect(loadPreferences()).toEqual(latest);
});

it('syncs a detached Inbox change without passing any message, session or unread data', async () => {
  await settings();
  await click(pop);
  const before = loadPreferences();
  await action({ type: 'change', patch: { interfaceLayout: 'inbox' } });
  await action({ type: 'change', patch: { inboxNeedsAttentionOnly: true } });
  const saved = { ...before, interfaceLayout: 'inbox' as const, inboxNeedsAttentionOnly: true };
  expect(loadPreferences()).toEqual(saved);
  expect(host.sync).toHaveBeenLastCalledWith({ preferences: displayPrefs(saved) });
  expect(JSON.stringify(host.sync.mock.calls)).not.toMatch(/private|Original chat|openTabs|unread|autoAcceptPermissions/);
  await action({ type: 'change', patch: { inboxNeedsAttentionOnly: 'false' } });
  await action({ type: 'change', patch: { inboxNeedsAttentionOnly: false, unread: [] } });
  expect(loadPreferences()).toEqual(saved);
});

it('syncs only the turn token display choice with detached settings', async () => {
  await settings();
  await click(pop);
  const before = loadPreferences();
  await action({ type: 'change', patch: { turnTokens: 'summary' } });
  expect(loadPreferences()).toEqual({ ...before, turnTokens: 'summary' });
  await action({ type: 'change', patch: { turnTokens: 'detailed', tokenCounts: [500] } });
  expect(loadPreferences().turnTokens).toBe('summary');
  expect(host.sync).toHaveBeenLastCalledWith({ preferences: displayPrefs(loadPreferences()) });
});

it('acknowledges independent prose and code wrap preferences and rejects malformed detached edits', async () => {
  await settings();
  await click(pop);
  const initial = loadPreferences();
  const patch = { wrapFileLines: true, wrapProseLines: false };
  await action({ type: 'change', patch });
  expect(loadPreferences()).toEqual({ ...initial, ...patch });
  expect(host.sync).toHaveBeenLastCalledWith({ preferences: { ...displayPrefs(initial), ...patch } });
  await action({ type: 'change', patch: { wrapProseLines: 'true', wrapFileLines: false } });
  expect(loadPreferences()).toEqual({ ...initial, ...patch });
  await action({ type: 'change', patch: { wrapProseLines: true } });
  expect(loadPreferences()).toEqual({ ...initial, wrapFileLines: true, wrapProseLines: true });
});

it('rejects a stale detached batch, acknowledges current values, then accepts an explicit retry', async () => {
  await settings();
  await click(pop);
  const latest = { ...loadPreferences(), zoom: 110 as const };
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify(latest));
  const patch = { zoom: 120, wrapCodeBlocks: true };
  await action({ type: 'change', patch });
  expect(loadPreferences()).toEqual(latest);
  expect(document.documentElement.dataset.zoom).toBe('110');
  expect(host.sync).toHaveBeenLastCalledWith({ preferences: displayPrefs(latest) });
  expect(container.textContent).toContain('Could not apply that change');
  await action({ type: 'change', patch });
  expect(loadPreferences()).toEqual({ ...latest, ...patch });
  expect(host.sync).toHaveBeenLastCalledWith({ preferences: { ...displayPrefs(latest), ...patch } });
});

it('switches high readability in place and keeps the visible composer under detached control', async () => {
  await settings();
  await click(pop);
  const before = loadPreferences();
  const input = one('.composer-input');
  const shell = one('.workbench-shell');
  expect(input).toBeTruthy();
  expect(shell.hasAttribute('data-high-readability')).toBe(false);
  for (const highReadability of [true, false]) {
    await action({ type: 'change', patch: { highReadability } });
    expect(one('.composer-input')).toBe(input);
    expect(one('.workbench-shell')).toBe(shell);
    expect(shell.hasAttribute('data-high-readability')).toBe(highReadability);
    expect(loadPreferences()).toEqual({ ...before, highReadability });
    expect(host.sync).toHaveBeenLastCalledWith({ preferences: { ...displayPrefs(before), highReadability } });
  }
});

it('routes only display changes and host navigation, ignoring stale callbacks and preserving unrelated state', async () => {
  await settings();
  await click(pop);
  expect(host.open.mock.calls[0]![0].tab).toBe('layout');
  const previous = loadPreferences();
  await action({ type: 'change', patch: { wrapCodeBlocks: true, timelineWidth: 'wide' } });
  expect(one('.workbench-shell').dataset.timelineWidth).toBe('wide');
  expect(loadPreferences()).toEqual({ ...previous, wrapCodeBlocks: true, timelineWidth: 'wide' });
  expect(host.sync).toHaveBeenLastCalledWith({ preferences: displayPrefs(loadPreferences()) });
  await action({ type: 'open', tab: 'timeline' });
  await act(async () => { await vi.dynamicImportSettled(); });
  expect(one('#settings-tab-timeline').getAttribute('aria-selected')).toBe('true');
  await click(wrap);
  expect(host.sync).toHaveBeenLastCalledWith({ preferences: {
    ...displayPrefs(previous), timelineWidth: 'wide', wrapCodeBlocks: false,
  } });
  await click(pop);
  await action({ type: 'change', patch: { zoom: 120 } }, 0);
  await action({ type: 'change', patch: { zoom: 120, autoAcceptPermissions: true } });
  await action({ type: 'open', tab: 'unrecognized' });
  expect(loadPreferences()).toEqual({ ...previous, timelineWidth: 'wide' });
  expect(one('.workbench-shell')).not.toBeNull();
  await action({ type: 'open', tab: 'permissions' });
  expect(one('#settings-tab-permissions').getAttribute('aria-selected')).toBe('true');
  expect(one(pop)).toBeNull();
});

it('rolls back a failed save and confirms the previous value, including after a closed window', async () => {
  await settings();
  await click(pop);
  const previous = loadPreferences();
  const write = vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => { throw new Error('quota'); });
  try {
    await action({ type: 'change', patch: { zoom: 120 } });
  } finally {
    write.mockRestore();
  }
  expect(loadPreferences()).toEqual(previous);
  expect(document.documentElement.dataset.zoom).toBe(String(previous.zoom));
  expect(host.sync).toHaveBeenCalledWith({ preferences: displayPrefs(previous) });
  host.sync.mockRejectedValueOnce('The settings window is closed.');
  await settings();
  await click('#settings-tab-timeline');
  await click(wrap);
  const calls = host.sync.mock.calls.length;
  await click(wrap);
  expect(host.sync).toHaveBeenCalledTimes(calls);
  await click(pop);
  await action({ type: 'change', patch: { zoom: 120 } });
  expect(document.documentElement.dataset.zoom).toBe('120');
  expect(loadPreferences().zoom).toBe(120);
});

it('opens default appearance from the command palette without traversing the settings page', async () => {
  await key('k', 'KeyK');
  await act(async () => setFieldValue(one('.palette-search-input') as HTMLInputElement, 'display settings', 16));
  await click(pop);
  expect(host.open.mock.calls[0][0].tab).toBe('appearance');
  expect(one('.settings-view')).toBeNull();
  expect(one('.composer-input')).not.toBeNull();
});
