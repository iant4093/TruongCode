// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { SettingsOverview, WorkspaceSnapshot } from '../contract';
import { APPROVAL_LIFETIME } from '../lib/projectApprovals';
import { settingsTarget } from '../lib/settingsSearch';
import * as updates from '../lib/update';
import { SESSION_ID_2, snapshot } from './fixtures';

const host = vi.hoisted(() => ({ invoke: vi.fn(), preview: vi.fn(), forget: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke: host.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));

const workspace = snapshot().workspace_path;
const receipt = {
  review_id: '530a35bf-073e-44e9-8310-ca6bbd00c2c6',
  groups: [
    { group: 'shell', count: 1 }, { group: 'subagent', count: 2 },
    { group: 'classify:openai/gpt-6-luna', count: 3 }, { group: 'classify:google/gemini-decision-1', count: 4 },
    { group: 'classify:google/gemini-decision-2', count: 5 },
  ],
};
const overview: SettingsOverview = {
  config_path: 'config.toml', title_model: null, subagent_model: null, general_model: null,
  auto_resume: true, custom_agents: [], custom_agent_notices: [], custom_agent_rows: [], custom_commands: [],
  custom_command_notices: [], custom_skill_rows: [], custom_skill_notices: [], mcp_servers: [],
  openai_decisions_workspace: workspace, google_decisions_workspace: workspace, compatible_skills_workspace: workspace,
  websearch_provider: 'auto', tavily_key_set: false, exa_key_set: false,
  permissions: [{ action: 'edit', effect: 'ask', rules: [], has_pattern_rules: false, pattern_count: 0 }],
};
let root: Root;
let container: HTMLElement;
const scroll = Element.prototype.scrollIntoView;
const get = (selector: string) => container.querySelector<HTMLButtonElement>(selector)!;
const card = () => get('.settings-approvals');
const review = () => get('.settings-approvals button');
const rows = () => Array.from(container.querySelectorAll<HTMLButtonElement>('.settings-approvals li button[aria-expanded]'));
const cancel = () => get('.settings-approvals-confirm button');
const confirm = () => get('.settings-approvals-confirm .button-danger-quiet');
const global = () => get('[data-action="edit"] .settings-permission-choice.is-allow');
const click = (target: HTMLElement) => act(async () => target.click());
const key = (key: string, init: KeyboardEventInit = {}) => act(async () => {
  (document.activeElement ?? window).dispatchEvent(new KeyboardEvent('keydown', {
    bubbles: true, cancelable: true, key, ...init,
  }));
});
const tab = (name: string) => click(get('#settings-tab-' + name));

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  Element.prototype.scrollIntoView = vi.fn();
  localStorage.clear();
  for (const mock of Object.values(host)) mock.mockReset();
  host.preview.mockResolvedValue(receipt);
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  expect(document.body.innerHTML).not.toMatch(/sensitive|530a35bf|classify:/);
  expect(JSON.stringify(localStorage)).not.toMatch(/sensitive|530a35bf|classify:/);
  act(() => root.unmount());
  container.remove();
  Element.prototype.scrollIntoView = scroll;
  localStorage.clear();
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  expect(host.invoke.mock.calls.filter(([name]) =>
    ['send_prompt', 'reload_workspace', 'new_session', 'load_session', 'cancel_turn', 'reply_permission',
      'set_permission', 'add_permission_rule', 'remove_permission_rule'].includes(name))).toEqual([]);
});

async function mount(board: Partial<WorkspaceSnapshot> = {}, settings: Partial<SettingsOverview> = {}) {
  const displayed = snapshot(board);
  host.invoke.mockImplementation(async (name: string, args?: unknown) => {
    switch (name) {
      case 'bootstrap': return displayed;
      case 'get_settings_overview': return { ...overview, ...settings };
      case 'preview_project_approvals': return host.preview(args);
      case 'forget_project_approvals': return host.forget(args);
      case 'get_home_overview': return { workspace_path: displayed.workspace_path, projects: [], sessions: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'get_session_archives': return {};
      case 'list_empty_sessions': case 'prune_empty_sessions': case 'list_projects':
      case 'pending_questions': case 'pending_secret_requests': return [];
      default: throw new Error('Unexpected native request');
    }
  });
  await act(async () => root.render(createElement(App)));
  await key(',', { ctrlKey: true });
  await act(async () => { await vi.dynamicImportSettled(); });
  await tab('permissions');
  expect(host.preview).not.toHaveBeenCalled();
  expect(host.forget).not.toHaveBeenCalled();
}

it('opens an explicit review, preserves global controls and returns focus on Escape or Cancel', async () => {
  await mount();
  expect(settingsTarget(container, 'Saved project approvals')).toBe(get('#project-approvals-title'));
  expect(container.querySelectorAll('.settings-permission-label-row')).toHaveLength(9);
  expect(container.querySelectorAll('.settings-permission-choices')).toHaveLength(9);
  expect(card().textContent).toContain(workspace);
  expect(card().textContent).toContain('global rules or chat access modes');
  expect(card().textContent).toContain('stop actions that already started');
  expect(rows()).toHaveLength(0);
  await click(review());
  expect(host.preview).toHaveBeenCalledExactlyOnceWith({ request: { workspace_path: workspace } });
  expect(rows()).toHaveLength(5);
  expect(rows()[0]!.getAttribute('aria-label')).toBe('Forget 1 approval for Shell commands…');
  expect(card().textContent).toContain('Subagents (excluding paid classifications)');
  expect(card().textContent).toContain('Google Gemini Decision 2');
  expect(card().textContent).toContain('OpenAI GPT-6 Luna');
  const opener = rows()[4]!;
  await click(opener);
  expect(document.activeElement).toBe(cancel());
  expect(confirm().getAttribute('aria-describedby')).toBe('approval-question');
  await key('Escape');
  expect(document.activeElement).toBe(opener);
  expect(confirm()).toBeNull();
  await click(opener);
  await click(cancel());
  expect(document.activeElement).toBe(opener);
  await key('Escape');
  expect(document.activeElement).toBe(review());
  expect(rows()).toHaveLength(0);
  expect(host.forget).not.toHaveBeenCalled();
  expect(global().disabled).toBe(false);
});

it.each(receipt.groups)('forgets just $group once after a second action and requires a new review', async (item) => {
  await mount();
  let resolve!: (value: { removed: number }) => void;
  host.forget.mockReturnValueOnce(new Promise((done) => { resolve = done; }));
  await act(async () => { review().click(); review().click(); });
  await click(rows()[receipt.groups.indexOf(item)]!);
  expect(host.forget).not.toHaveBeenCalled();
  const button = confirm();
  button.focus();
  await act(async () => { button.click(); button.click(); });
  expect(document.activeElement).toBe(review());
  expect(rows()).toHaveLength(0);
  expect(global().disabled).toBe(true);
  await click(global());
  await click(review());
  await act(async () => resolve({ removed: item.count }));
  expect(host.forget).toHaveBeenCalledExactlyOnceWith({ request: {
    workspace_path: workspace, review_id: receipt.review_id, group: item.group,
  } });
  expect(host.preview).toHaveBeenCalledTimes(1);
  expect(card().textContent).toContain('Forgot ' + item.count + ' approval');
  expect(rows()).toHaveLength(0);
  expect(global().disabled).toBe(false);
  host.preview.mockResolvedValueOnce({ ...receipt, groups: [] });
  await click(review());
  expect(card().textContent).toContain('No saved approvals');
});

it.each(['busy', 'background', 'foreign', 'null', 'stale overview', 'misleading path'])(
  'keeps review locked for %s', async (reason) => {
    const board = reason === 'background' ? { running_session_ids: [SESSION_ID_2] }
      : reason === 'misleading path' ? { workspace_path: '/work/../demo' } : { busy: reason === 'busy' };
    await mount(board, reason === 'foreign' ? { openai_decisions_workspace: '/other' }
      : reason === 'null' ? { openai_decisions_workspace: null }
      : reason === 'stale overview' ? { google_decisions_workspace: '/older' } : {});
    expect(review().disabled).toBe(true);
    await click(review());
    expect(host.preview).not.toHaveBeenCalled();
  },
);

it('invalidates a chosen row immediately on refresh and hides host errors and unexpected targets', async () => {
  await mount();
  await click(review());
  await click(rows()[0]!);
  const stale = confirm();
  let reject!: (value: Error) => void;
  host.preview.mockReturnValueOnce(new Promise((_resolve, fail) => { reject = fail; }));
  await click(review());
  expect(rows()).toHaveLength(0);
  expect(confirm()).toBeNull();
  await click(review());
  await click(stale);
  expect(host.preview).toHaveBeenCalledTimes(2);
  await act(async () => reject(new Error('sensitive-host-error')));
  expect(card().textContent).toContain('Could not verify');
  host.preview.mockResolvedValueOnce({ ...receipt, groups: [...receipt.groups, { group: 'sensitive', count: 1 }] });
  await click(review());
  expect(rows()).toHaveLength(0);
  expect(card().textContent).toContain('Could not verify');
  expect(host.forget).not.toHaveBeenCalled();
});

it.each(['late review', 'late removal'])('drops a %s after leaving and returning', async (phase) => {
  await mount();
  let resolve!: (value: unknown) => void;
  const delayed = new Promise((done) => { resolve = done; });
  if (phase === 'late review') {
    host.preview.mockReturnValueOnce(delayed);
    await click(review());
  } else {
    host.forget.mockReturnValueOnce(delayed);
    await click(review());
    await click(rows()[0]!);
    await click(confirm());
  }
  await tab('appearance');
  await tab('permissions');
  await act(async () => resolve(phase === 'late review' ? receipt : { removed: 1 }));
  expect(rows()).toHaveLength(0);
  expect(card().textContent).not.toMatch(/Forgot|Could not verify/);
  await click(review());
  expect(rows()).toHaveLength(5);
  expect(host.forget).toHaveBeenCalledTimes(phase === 'late review' ? 0 : 1);
});

it.each(['expired', 'clock jump', 'wrong host', 'update started', 'wrong count', 'lost receipt'])(
  'does not retain or replay the ticket after %s', async (reason) => {
    await mount();
    if (reason === 'expired') vi.useFakeTimers();
    await click(review());
    await click(rows()[1]!);
    if (reason === 'expired') {
      act(() => vi.advanceTimersByTime(APPROVAL_LIFETIME));
    } else {
      if (reason === 'clock jump') vi.spyOn(Date, 'now').mockReturnValue(Date.now() + APPROVAL_LIFETIME);
      if (reason === 'wrong host') Reflect.deleteProperty(window, '__TAURI_INTERNALS__');
      if (reason === 'update started') vi.spyOn(updates, 'isUpdateInFlight').mockReturnValue(true);
      if (reason === 'wrong count') host.forget.mockResolvedValueOnce({ removed: 1 });
      if (reason === 'lost receipt') host.forget.mockRejectedValueOnce(new Error('sensitive'));
      await click(confirm());
    }
    expect(rows()).toHaveLength(0);
    if (reason === 'expired' || reason === 'clock jump') {
      expect(card().textContent).toContain('Review expired');
    }
    expect(host.forget).toHaveBeenCalledTimes(reason === 'wrong count' || reason === 'lost receipt' ? 1 : 0);
  },
);
