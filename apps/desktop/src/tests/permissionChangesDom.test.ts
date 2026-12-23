// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { PermissionEffect, PermissionSetting, SettingsOverview, WorkspaceSnapshot } from '../contract';
import { setFieldValue } from '../lib/fieldEdit';
import * as updates from '../lib/update';
import { paletteSettings } from '../lib/settingsSearch';
import { SESSION_ID_2, snapshot } from './fixtures';

const host = vi.hoisted(() => ({ invoke: vi.fn(), write: vi.fn(), read: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke: host.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));

const workspace = snapshot().workspace_path;
const revision = 'a'.repeat(64);
const saved = 'b'.repeat(64);
const pattern = 'sensitive-commands *';
const simple = (effect: PermissionEffect): PermissionSetting => ({
  action: 'shell', effect, has_pattern_rules: false, pattern_count: 0, rules: [],
});
const table: PermissionSetting = {
  ...simple('ask'), has_pattern_rules: true, pattern_count: 2,
  rules: [{ action: 'shell', pattern: '*', effect: 'ask' }, { action: 'shell', pattern, effect: 'deny' }],
};
function overview(setting = table, rev: string | null = revision): SettingsOverview {
  return {
    config_path: 'config.toml', title_model: null, subagent_model: null, general_model: null,
    auto_resume: true, custom_agents: [], custom_agent_notices: [], custom_agent_rows: [], custom_commands: [],
    custom_command_notices: [], custom_skill_rows: [], custom_skill_notices: [], mcp_servers: [],
    websearch_provider: 'auto', tavily_key_set: false, exa_key_set: false, openai_decisions_workspace: workspace,
    permissions: [setting], ...(rev === null ? {} : { permission_revision: rev }),
  };
}
const scope = { workspace_path: workspace, revision, action: 'shell' };

let root: Root;
let container: HTMLElement;
const scroll = Element.prototype.scrollIntoView;
const node = (selector: string) => container.querySelector<HTMLButtonElement>(selector)!;
const row = (selector: string) => node('[data-action="shell"] ' + selector);
const choose = (effect: PermissionEffect) => row('.settings-permission-choice.is-' + effect);
const dialog = () => node('.permission-replace');
const cancel = () => node('.permission-replace button');
const confirm = () => node('.permission-replace .button-danger');
const retry = () => node('.settings-retry');
const click = (target: HTMLElement) => act(async () => target.click());
const tab = (name: string) => click(node('#settings-tab-' + name));
const key = (key: string, init: KeyboardEventInit = {}) => act(async () => {
  (document.activeElement ?? window).dispatchEvent(new KeyboardEvent('keydown', {
    bubbles: true, cancelable: true, key, ...init,
  }));
});

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  Element.prototype.scrollIntoView = vi.fn();
  localStorage.clear();
  for (const mock of Object.values(host)) mock.mockReset();
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  for (const item of container.querySelectorAll('.toast, .settings-error-row, .permission-replace')) {
    expect(item.textContent).not.toContain('sensitive');
  }
  expect(JSON.stringify(localStorage)).not.toContain('sensitive');
  expect(JSON.stringify(localStorage)).not.toContain(revision);
  act(() => root.unmount());
  container.remove();
  Element.prototype.scrollIntoView = scroll;
  localStorage.clear();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  expect(host.invoke.mock.calls.filter(([name]) =>
    ['send_prompt', 'new_session', 'cancel_turn', 'reply_permission', 'preview_project_approvals',
      'forget_project_approvals'].includes(name))).toEqual([]);
});

async function mount(settings = overview(), board: Partial<WorkspaceSnapshot> = {}) {
  host.read.mockResolvedValue(settings);
  host.invoke.mockImplementation(async (name: string, args?: unknown) => {
    switch (name) {
      case 'bootstrap': return snapshot(board);
      case 'get_settings_overview': return host.read();
      case 'set_permission_here': case 'add_permission_rule_here': case 'remove_permission_rule_here':
      case 'set_permission': case 'add_permission_rule': case 'remove_permission_rule': return host.write(name, args);
      case 'get_home_overview': return { workspace_path: workspace, projects: [], sessions: [] };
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
  expect(host.write).not.toHaveBeenCalled();
}

it('keeps a private list collapsed, opens a counts-only confirmation even on the active mode, and cancels safely', async () => {
  await mount();
  expect(container.textContent).not.toContain(pattern);
  expect(paletteSettings('replace global patterns')[0]).toMatchObject({ tab: 'permissions' });
  const trigger = choose('ask');
  expect(trigger.getAttribute('aria-checked')).toBe('true');
  expect(trigger.getAttribute('aria-haspopup')).toBe('dialog');
  await act(async () => { trigger.click(); trigger.click(); });
  expect(dialog().textContent).toContain('0 Allow · 1 Ask · 1 Deny');
  expect(dialog().textContent).toContain('across all projects');
  expect(dialog().textContent).not.toContain(pattern);
  expect(document.activeElement).toBe(cancel());
  await key('Tab', { shiftKey: true });
  expect(document.activeElement).toBe(confirm());
  await key('Tab');
  expect(document.activeElement).toBe(cancel());
  await key('Escape');
  expect(document.activeElement).toBe(trigger);
  expect(dialog()).toBeNull();
  await click(trigger);
  await click(cancel());
  expect(document.activeElement).toBe(trigger);
  expect(host.write).not.toHaveBeenCalled();
});

it.each(['allow', 'ask', 'deny'] as const)('replaces a table with %s only after separate explicit confirmation', async (effect) => {
  await mount();
  const origin = choose(effect);
  await click(origin);
  expect(host.write).not.toHaveBeenCalled();
  const save = confirm();
  let resolve!: (value: SettingsOverview) => void;
  host.write.mockReturnValueOnce(new Promise((done) => { resolve = done; }));
  await act(async () => { save.click(); save.click(); });
  expect(choose('ask').disabled).toBe(true);
  expect(dialog()).toBeNull();
  expect(host.write).toHaveBeenCalledExactlyOnceWith('set_permission_here', {
    request: { ...scope, effect, replace_patterns: true },
  });
  await act(async () => resolve(overview(simple(effect), saved)));
  expect(origin.getAttribute('aria-checked')).toBe('true');
  expect(origin.disabled).toBe(false);
  expect(document.activeElement).toBe(origin);
  await click(origin);
  expect(host.write).toHaveBeenCalledTimes(1);
});

it('requires confirmation for an empty table', async () => {
  await mount(overview({ ...table, rules: [], pattern_count: 0 }));
  await click(choose('allow'));
  expect(dialog().textContent).toContain('empty pattern table');
  host.write.mockResolvedValueOnce(overview(simple('allow'), saved));
  await click(confirm());
  expect(host.write).toHaveBeenCalledExactlyOnceWith('set_permission_here', {
    request: { ...scope, effect: 'allow', replace_patterns: true },
  });
});

it.each([true, false])('keeps a simple mode change direct and the active mode inert, modern = %s', async (modern) => {
  await mount(overview(simple('ask'), modern ? revision : null));
  await click(choose('ask'));
  expect(host.write).not.toHaveBeenCalled();
  host.write.mockResolvedValueOnce(overview(simple('deny'), modern ? saved : null));
  await click(choose('deny'));
  expect(dialog()).toBeNull();
  expect(host.write).toHaveBeenCalledExactlyOnceWith(modern ? 'set_permission_here' : 'set_permission',
    modern ? { request: { ...scope, effect: 'deny', replace_patterns: false } } : { action: 'shell', effect: 'deny' });
  expect(choose('deny').getAttribute('aria-checked')).toBe('true');
});

it.each([true, false])('adds and removes just one pattern without copying it to notices, modern = %s', async (modern) => {
  await mount(overview(table, modern ? revision : null));
  if (modern) await click(row('.settings-permission-rules-toggle'));
  else {
    expect(choose('allow').disabled).toBe(true);
    await click(choose('allow'));
    expect(dialog()).toBeNull();
    expect(host.write).not.toHaveBeenCalled();
  }
  const input = row('input') as unknown as HTMLInputElement;
  const extra = { pattern: 'sensitive-new *', effect: 'allow' as const, action: 'shell' };
  await act(async () => setFieldValue(input, extra.pattern, extra.pattern.length));
  host.write.mockResolvedValueOnce(overview({ ...table, pattern_count: 3, rules: [...table.rules, extra] },
    modern ? saved : null));
  await click(row('button[type="submit"]'));
  expect(input.value).toBe('');
  expect(host.write).toHaveBeenCalledExactlyOnceWith(modern ? 'add_permission_rule_here' : 'add_permission_rule',
    modern ? { request: { ...scope, ...extra } } : extra);
  host.write.mockResolvedValueOnce(overview(table, modern ? 'c'.repeat(64) : null));
  await click(row('li:last-child button'));
  expect(host.write).toHaveBeenLastCalledWith(modern ? 'remove_permission_rule_here' : 'remove_permission_rule',
    modern ? { request: { ...scope, ...extra, revision: saved } } : extra);
  expect(host.write).toHaveBeenCalledTimes(2);
  expect(container.textContent).not.toContain(extra.pattern);
});

it.each(['rejected', 'stale revision', 'missing revision', 'wrong owner', 'wrong setting', 'still patterned'])(
  'never retries or falls back when the confirmed operation is %s', async (failure) => {
    await mount();
    const response = overview(simple('allow'), saved);
    const outputs: Record<string, SettingsOverview> = {
      'stale revision': overview(simple('allow')),
      'missing revision': overview(simple('allow'), null),
      'wrong owner': { ...response, google_decisions_workspace: '/elsewhere' },
      'wrong setting': overview(simple('deny'), saved), 'still patterned': overview(table, saved),
    };
    if (failure === 'rejected') host.write.mockRejectedValueOnce(new Error('sensitive failure'));
    else host.write.mockResolvedValueOnce(outputs[failure]);
    await click(choose('allow'));
    await click(confirm());
    expect(choose('ask').getAttribute('aria-checked')).toBe('true');
    expect(choose('allow').disabled).toBe(true);
    expect(retry().textContent).toContain('Refresh permissions');
    expect(document.activeElement).toBe(retry());
    expect(dialog()).toBeNull();
    host.read.mockResolvedValueOnce(overview(simple('ask'), null));
    await click(retry());
    expect(choose('allow').disabled).toBe(true);
    await click(retry());
    expect(choose('allow').disabled).toBe(false);
    expect(host.write).toHaveBeenCalledTimes(1);
  },
);

it.each(['busy', 'background', 'foreign', 'malformed revision', 'alias mismatch', 'duplicate'])(
  'locks the editor on %s', async (scenario) => {
    const settings = overview();
    if (scenario === 'foreign') settings.openai_decisions_workspace = '/other';
    if (scenario === 'malformed revision') settings.permission_revision = 'bad';
    if (scenario === 'alias mismatch') settings.permissions = [{ ...table, has_pattern_rules: false, pattern_count: 0 }];
    if (scenario === 'duplicate') settings.permissions = [table, table];
    await mount(settings, scenario === 'background' ? { running_session_ids: [SESSION_ID_2] } : { busy: scenario === 'busy' });
    expect(choose('deny').disabled).toBe(true);
    await click(choose('deny'));
    expect(dialog()).toBeNull();
    expect(host.write).not.toHaveBeenCalled();
  },
);

it.each(['add', 'remove'])('keeps a private %s failure local and never downgrades a failed write', async (operation) => {
  await mount();
  await click(row('.settings-permission-rules-toggle'));
  const input = row('input') as unknown as HTMLInputElement;
  const draft = 'sensitive-draft *';
  await act(async () => setFieldValue(input, draft, draft.length));
  host.write.mockRejectedValueOnce(new Error('sensitive native error'));
  await click(row(operation === 'add' ? 'button[type="submit"]' : 'li:last-child button'));
  expect(input.value).toBe(draft);
  expect(choose('allow').disabled).toBe(true);
  expect(host.write).toHaveBeenCalledExactlyOnceWith(operation + '_permission_rule_here', {
    request: { ...scope, pattern: operation === 'add' ? draft : pattern, effect: operation === 'add' ? 'allow' : 'deny' },
  });
  await click(retry());
  expect(host.write).toHaveBeenCalledTimes(1);
  expect(input.value).toBe(draft);
});

it('never falls back to the unchecked endpoint after a host sends a null revision', async () => {
  await mount({ ...overview(simple('ask')), permission_revision: null });
  expect(choose('allow').disabled).toBe(true);
  host.read.mockResolvedValueOnce(overview(simple('ask'), null));
  await click(retry());
  expect(choose('allow').disabled).toBe(true);
  expect(host.write).not.toHaveBeenCalled();
});

it('does not steal focus if the user moves to search during a replacement', async () => {
  await mount();
  let finish!: (value: SettingsOverview) => void;
  host.write.mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
  await click(choose('deny'));
  await click(confirm());
  const search = node('#settings-search-input');
  await act(async () => search.focus());
  await act(async () => finish(overview(simple('deny'), saved)));
  expect(document.activeElement).toBe(search);
  expect(choose('deny').getAttribute('aria-checked')).toBe('true');
});

it('rejects a detached confirmation and a newly started update before sending', async () => {
  await mount();
  await click(choose('allow'));
  const old = confirm();
  await tab('appearance');
  await tab('permissions');
  await click(old);
  expect(dialog()).toBeNull();
  await click(choose('deny'));
  vi.spyOn(updates, 'isUpdateInFlight').mockReturnValue(true);
  await click(confirm());
  expect(host.write).not.toHaveBeenCalled();
});

it('rejects a reply after revisiting Permissions, even with the same revision and workspace', async () => {
  await mount();
  let finish!: (value: SettingsOverview) => void;
  host.write.mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
  await click(choose('allow'));
  await click(confirm());
  await tab('appearance');
  await tab('permissions');
  await act(async () => finish(overview(simple('allow'), saved)));
  expect(choose('ask').getAttribute('aria-checked')).toBe('true');
  expect(choose('allow').disabled).toBe(true);
  expect(host.write).toHaveBeenCalledTimes(1);
});
