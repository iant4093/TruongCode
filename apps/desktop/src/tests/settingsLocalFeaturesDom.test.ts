// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { CompactionSettings, SettingsOverview, WorkspaceSnapshot } from '../contract';
import { setFieldValue } from '../lib/fieldEdit';
import { loadPreferences, PREFS_STORAGE_KEY } from '../lib/preferences';
import { paletteSettings, searchSettings, settingsTarget } from '../lib/settingsSearch';
import { SUBAGENT_MODEL_MAX_CHARS, validateGeneralModel, validateSubagentModel } from '../lib/settings';
import { model, session, snapshot, SESSION_ID_2 } from './fixtures';

const host = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke: host.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const overview: SettingsOverview = {
  config_path: 'config.toml', title_model: null, subagent_model: null, general_model: null,
  anthropic_thinking_titles: false, thinking_titles_blocked: false, mcp_app_views: false, mcp_app_views_blocked: false,
  anthropic_thinking_updates: false, thinking_updates_blocked: false,
  openai_responses_websocket: false, openai_responses_websocket_blocked: false,
  openai_concise_responses: false, openai_concise_responses_blocked: false,
  auto_resume: true, local_artifacts: false, openai_decisions: false, decisions_blocked: false,
  format_on_edit: false, session_control: false, session_control_blocked: false,
  custom_agents: [], custom_agent_notices: [], custom_agent_rows: [], custom_commands: [],
  custom_command_notices: [], custom_skill_rows: [], custom_skill_notices: [],
  websearch_provider: 'auto', tavily_key_set: false, exa_key_set: false,
  permissions: [], mcp_servers: [],
};
let root: Root;
let container: HTMLElement;
let settings: SettingsOverview;
const originalScroll = Element.prototype.scrollIntoView;
const save = vi.fn();
const checkRelease = vi.fn();
const installRelease = vi.fn();
const titles = 'Anthropic thinking titles';
const updates = 'Claude progress updates';
const socket = 'OpenAI Responses WebSocket';
const concise = 'Concise OpenAI responses';
const apps = 'MCP App previews';
const toggle = (label: string) =>
  container.querySelector<HTMLButtonElement>('button[aria-label="' + label + '"]')!;
const checked = (label: string) => toggle(label).getAttribute('aria-checked');
const note = (label: string) => document.getElementById(toggle(label).getAttribute('aria-describedby')!)!.textContent!;
const open = () => act(async () => {
  window.dispatchEvent(new KeyboardEvent('keydown', { key: ',', ctrlKey: true, cancelable: true }));
});
const click = (label: string) => act(async () => toggle(label).click());

beforeEach(() => {
  localStorage.clear();
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  Element.prototype.scrollIntoView = vi.fn();
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
  settings = { ...overview };
  save.mockReset();
  checkRelease.mockReset();
  installRelease.mockReset();
  host.invoke.mockReset();
});

async function mount(overrides: Partial<WorkspaceSnapshot> = {}) {
  const displayed = snapshot(overrides);
  host.invoke.mockImplementation(async (name: string, args?: { enabled: boolean }) => {
    switch (name) {
      case 'bootstrap': return displayed;
      case 'check_update_feed': return checkRelease();
      case 'install_native_update': return installRelease(args);
      case 'get_settings_overview': return settings;
      case 'set_lsp_navigation':
      case 'set_compatible_skills':
      case 'set_local_feature':
      case 'set_title_model':
      case 'set_subagent_model':
      case 'set_general_model':
      case 'set_compaction': return save(args);
      case 'get_home_overview': return { workspace_path: displayed.workspace_path, projects: [], sessions: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_empty_sessions':
      case 'list_projects':
      case 'pending_questions':
      case 'pending_secret_requests': return [];
      default: throw new Error('Unexpected native request');
    }
  });
  await act(async () => root.render(createElement(App)));
  await open();
  await act(async () => { await vi.dynamicImportSettled(); });
}

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  Element.prototype.scrollIntoView = originalScroll;
  localStorage.clear();
  vi.unstubAllGlobals();
  expect(host.invoke.mock.calls.some(([name]) =>
    ['new_session', 'load_session', 'send_prompt', 'steer_prompt', 'cancel_turn', 'reply_permission',
      'set_openai_decisions', 'set_openai_decisions_here', 'set_google_decisions', 'set_session_control',
      'set_format_on_edit', 'set_local_artifacts', 'reload_workspace'].includes(name)
  )).toBe(false);
});

const skillLabel = 'Compatible project skills';
const source = { id: 'Ship.v2', name: 'Ship safely', path: '.claude/skills/Ship.v2/SKILL.md', autoinvoke: true };
const project = snapshot().workspace_path;
const languageLabel = 'Language server navigation';
const language = {
  lsp_navigation_workspace: project, lsp_navigation: false, lsp_navigation_blocked: false, lsp_navigation_locked: false,
  language_servers: [
    { id: 'custom-rust', disabled: false, extensions: ['rs'], command: 'private-command', init: 'private-token' },
    { id: 'python', disabled: true, extensions: ['py', 'pyi'] },
    { id: 'unused', disabled: true, extensions: [] },
  ],
};

it('shows project routes on demand and changes only global language access after confirmation', async () => {
  settings = { ...settings, ...language };
  await mount();
  const button = toggle(languageLabel);
  expect(checked(languageLabel)).toBe('false');
  expect(settingsTarget(container, languageLabel)).toBe(button.closest('.settings-pref-row'));
  for (const copy of ['Outline', 'Go to definition', 'lsp tool', 'across projects', 'start and read project files',
    'trusted projects and servers', 'Reopen files']) expect(note(languageLabel)).toContain(copy);
  const detail = container.querySelector<HTMLDetailsElement>('.settings-language-servers')!;
  expect(detail.textContent).not.toContain('custom-rust');
  await act(async () => {
    detail.open = true;
    detail.dispatchEvent(new Event('toggle'));
  });
  for (const text of ['custom-rust', '.rs', 'Configured', 'python', 'Disabled', '.py, .pyi', 'No file types assigned']) {
    expect(detail.textContent).toContain(text);
  }
  expect(container.innerHTML).not.toMatch(/private-command|private-token/);
  expect(host.invoke.mock.calls.map(([cmd]) => cmd).filter((cmd) => /lsp|language_server|workspace_file/.test(cmd))).toEqual([]);
  let finish!: (result: SettingsOverview) => void;
  save.mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
  button.focus();
  await click(languageLabel);
  await click(languageLabel);
  expect(save).toHaveBeenCalledExactlyOnceWith({ workspacePath: project, enabled: true });
  expect(host.invoke).toHaveBeenCalledWith('set_lsp_navigation', { workspacePath: project, enabled: true });
  expect(button.disabled).toBe(true);
  expect(toggle(titles).disabled).toBe(true);
  expect(checked(languageLabel)).toBe('false');
  button.blur();
  await act(async () => finish({
    ...settings, lsp_navigation: true, lsp_navigation_blocked: true, anthropic_thinking_titles: true,
    language_servers: [{ id: 'newname', extensions: ['js'], disabled: false }],
  }));
  expect(document.activeElement).toBe(button);
  expect(checked(languageLabel)).toBe('true');
  expect(checked(titles)).toBe('false');
  expect(note(languageLabel)).toContain('project blocks navigation');
  expect(detail.textContent).toContain('newname');
  expect(detail.textContent).not.toContain('custom-rust');
  expect(JSON.stringify(localStorage)).not.toMatch(/newname|custom-rust|private-command|private-token/);
  save.mockResolvedValueOnce(settings);
  await click(languageLabel);
  expect(save).toHaveBeenLastCalledWith({ workspacePath: project, enabled: false });
  expect(checked(languageLabel)).toBe('false');
  expect(note(languageLabel)).not.toContain('project blocks');
});

it('does not expose language errors, accept a stale save or retry without another click', async () => {
  settings = { ...settings, ...language };
  await mount();
  const accepted = { ...settings, lsp_navigation: true };
  const bad = [
    { ...accepted, config_path: '/private' },
    { ...accepted, lsp_navigation_workspace: '/private' },
    { ...accepted, lsp_navigation_locked: true },
    { ...accepted, language_servers: [{ id: '/private', extensions: ['c'], disabled: false }] },
    settings,
  ];
  save.mockRejectedValueOnce(new Error('/private'));
  for (const value of bad) save.mockResolvedValueOnce(value);
  for (let index = 0; index <= bad.length; index++) {
    await click(languageLabel);
    expect(checked(languageLabel)).toBe('false');
    expect(container.textContent).not.toContain('/private');
    expect(container.textContent).toContain('Could not save language navigation.');
    expect(save).toHaveBeenCalledTimes(index + 1);
  }
  const hint = 'Language settings changed. Reload the workspace before saving.';
  save.mockRejectedValueOnce(hint);
  await click(languageLabel);
  expect(container.textContent).toContain(hint);
  save.mockResolvedValueOnce(accepted);
  await click(languageLabel);
  expect(checked(languageLabel)).toBe('true');
  expect(container.textContent).not.toContain(hint);
});

it('retains the newer project veto and focus after a deferred language save', async () => {
  settings = { ...settings, ...language };
  await mount();
  let finish!: (result: SettingsOverview) => void;
  save.mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
  const stale = { ...settings, lsp_navigation: true };
  toggle(languageLabel).focus();
  await click(languageLabel);
  settings = { ...settings, lsp_navigation_blocked: true };
  await open();
  const search = container.querySelector<HTMLInputElement>('[aria-label="Search settings"]')!;
  act(() => search.focus());
  await act(async () => finish(stale));
  expect(document.activeElement).toBe(search);
  expect(checked(languageLabel)).toBe('false');
  expect(note(languageLabel)).toContain('project blocks navigation');
  expect(save).toHaveBeenCalledTimes(1);
});

it.each(['old', 'missing', 'other', 'malformed', 'managed', 'busy', 'other chat', 'no routes'])(
  'guards language navigation for %s', async (mode) => {
    if (mode !== 'old') settings = { ...settings, ...language };
    if (mode === 'missing') delete settings.lsp_navigation_workspace;
    if (mode === 'other') settings.lsp_navigation_workspace = '/different';
    if (mode === 'malformed') delete settings.language_servers;
    if (mode === 'managed') settings = { ...settings, lsp_navigation: true, lsp_navigation_locked: true };
    if (mode === 'no routes') settings = { ...settings, lsp_navigation_blocked: true, language_servers: [] };
    await mount(mode === 'other chat' ? {
      sessions: [session(), session({ id: SESSION_ID_2 })], running_session_ids: [SESSION_ID_2], running_session_id: SESSION_ID_2,
    } : { busy: mode === 'busy' });
    if (['old', 'missing', 'other', 'malformed'].includes(mode)) {
      expect(toggle(languageLabel)).toBeNull();
      expect(container.querySelector('.settings-language-servers')).toBeNull();
    } else if (mode === 'no routes') {
      expect(toggle(languageLabel).disabled).toBe(false);
      expect(note(languageLabel)).toContain('No language servers are enabled');
    } else {
      expect(toggle(languageLabel).disabled).toBe(true);
      await click(languageLabel);
      if (mode === 'managed') {
        expect(checked(languageLabel)).toBe('true');
        expect(note(languageLabel)).toContain('global configuration controls');
      } else expect(note(languageLabel)).toContain('Finish running chats');
    }
    expect(save).not.toHaveBeenCalled();
  },
);

const discovery = {
  compatible_skills_workspace: project, compatible_skills: false,
  compatible_skills_blocked: false, compatible_skill_rows: [source],
};
const skillsTab = () => act(async () => container.querySelector<HTMLButtonElement>('#settings-tab-skills')!.click());
const menuRequests = () => host.invoke.mock.calls.filter(([name]) => name === 'get_composer_menu').length;

it('reviews opt-in for this project, preserves the native editor and refreshes choices on both saves', async () => {
  settings = {
    ...settings, ...discovery,
    custom_skill_rows: [{
      id: 'local', name: 'Local', body: 'editable', scope: 'project', description: 'Read local notes.',
      path: '.opencode/skills/local/SKILL.md', overrides_global: false, shadowed: false, extra_fields: [],
    }],
  };
  await mount();
  await skillsTab();
  expect(checked(skillLabel)).toBe('false');
  expect(container.textContent).not.toContain(source.name);
  expect(searchSettings('.claude/skills').flat()[0]).toMatchObject({ tab: 'skills', label: skillLabel });
  expect(settingsTarget(container, skillLabel)).toBe(toggle(skillLabel).closest('.settings-pref-row'));
  for (const text of ['.agents/skills', '.claude/skills', '.opencode/skills', 'every project', 'names and descriptions',
    'Off by default', 'full instructions']) expect(note(skillLabel)).toContain(text);
  const requests = menuRequests();
  const editor = () => container.querySelector<HTMLButtonElement>('.skills-list .commands-edit')!;
  let finish!: (saved: SettingsOverview) => void;
  save.mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
  const button = toggle(skillLabel);
  button.focus();
  await click(skillLabel);
  await click(skillLabel);
  expect(save).toHaveBeenCalledExactlyOnceWith({ workspacePath: project, enabled: true });
  expect(host.invoke).toHaveBeenCalledWith('set_compatible_skills', { workspacePath: project, enabled: true });
  expect(editor().disabled).toBe(true);
  expect(button.disabled).toBe(true);
  expect(checked(skillLabel)).toBe('false');
  button.blur();
  const received = { ...source, body: 'Never render this', description: 'Never render this' };
  await act(async () => finish({
    ...overview, ...discovery, compatible_skills: true, compatible_skill_rows: [received],
  }));
  expect(document.activeElement).toBe(button);
  expect(checked(skillLabel)).toBe('true');
  expect(editor().disabled).toBe(false);
  expect(menuRequests()).toBe(requests + 1);
  const readonly = container.querySelector('.compatible-skills details')!;
  expect(readonly.textContent).toContain('1 read-only project skill');
  expect(readonly.querySelector('button, a, input, textarea')).toBeNull();
  for (const value of [source.id, source.name, source.path]) expect(readonly.textContent).toContain(value);
  expect(container.innerHTML).not.toContain('Never render this');
  expect(JSON.stringify(localStorage)).not.toContain(source.name);
  save.mockResolvedValueOnce(settings);
  await click(skillLabel);
  expect(save).toHaveBeenLastCalledWith({ workspacePath: project, enabled: false });
  expect(menuRequests()).toBe(requests + 2);
  expect(checked(skillLabel)).toBe('false');
  expect(container.textContent).not.toContain(source.name);
  expect(editor().disabled).toBe(false);
});

it('never exposes rejected replies, stale owners or invalid metadata in the Skills tab', async () => {
  settings = { ...settings, ...discovery };
  await mount();
  await skillsTab();
  const accepted = { ...settings, compatible_skills: true };
  const requests = menuRequests();
  save.mockRejectedValueOnce(new Error('private error'))
    .mockResolvedValueOnce({ ...accepted, compatible_skills_workspace: '/private error' })
    .mockResolvedValueOnce({ ...accepted, compatible_skills_workspace: undefined })
    .mockResolvedValueOnce({ ...accepted, compatible_skills_blocked: undefined })
    .mockResolvedValueOnce({ ...accepted, compatible_skill_rows: [{ ...source, path: '/private error' }] });
  for (let attempt = 0; attempt < 4; attempt++) {
    await click(skillLabel);
    expect(checked(skillLabel)).toBe('false');
    expect(container.textContent).toContain('Could not save compatible project skills');
    expect(container.textContent).not.toMatch(/private error|Ship safely/);
  }
  expect(menuRequests()).toBe(requests);
  await click(skillLabel);
  expect(checked(skillLabel)).toBe('true');
  expect(container.textContent).toContain('Could not verify');
  expect(container.textContent).not.toMatch(/private error|Ship safely/);
});

it('refreshes on a newer overview and hides stale compatible metadata under a project veto', async () => {
  settings = { ...settings, ...discovery };
  await mount();
  await skillsTab();
  let finish!: (saved: SettingsOverview) => void;
  save.mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
  await click(skillLabel);
  settings = { ...settings, compatible_skills: true, compatible_skills_blocked: true };
  await open();
  await act(async () => finish({ ...settings, compatible_skills_blocked: false }));
  await skillsTab();
  expect(checked(skillLabel)).toBe('true');
  expect(note(skillLabel)).toContain('disabled in this project');
  expect(container.textContent).not.toContain(source.name);
  save.mockResolvedValueOnce({ ...settings, ...discovery });
  await click(skillLabel);
  expect(checked(skillLabel)).toBe('false');
  expect(container.textContent).not.toContain(source.name);
});

it.each(['old', 'partial', 'busy', 'other chat', 'other workspace'])('does not switch skill discovery for %s', async (mode) => {
  if (mode !== 'old') settings = { ...settings, ...discovery, compatible_skills: true };
  if (mode === 'partial') delete settings.compatible_skills_workspace;
  if (mode === 'other workspace') settings.compatible_skills_workspace = '/different';
  await mount(mode === 'other chat' ? {
    sessions: [session(), session({ id: SESSION_ID_2 })],
    running_session_ids: [SESSION_ID_2], running_session_id: SESSION_ID_2,
  } : { busy: mode === 'busy' });
  await skillsTab();
  if (mode === 'other workspace') {
    expect(toggle(skillLabel)).toBeNull();
    expect(container.querySelector('.settings-retry')).not.toBeNull();
  } else {
    expect(toggle(skillLabel).disabled).toBe(true);
    await click(skillLabel);
    if (mode === 'other chat' || mode === 'busy') expect(note(skillLabel)).toContain('Finish running chats');
    else expect(container.textContent).not.toContain(source.name);
  }
  expect(save).not.toHaveBeenCalled();
});

it('names the global choices and their limits with searchable, descriptive switches', async () => {
  await mount();
  for (const [label, term, keywords] of [
    [titles, 'anthropic_thinking_titles', 'progress adaptive effort'],
    [updates, 'anthropic_thinking_updates', 'claude progress notes'],
    [socket, 'openai_responses_websocket', 'direct connection reuse'],
    [concise, 'openai_concise_responses', 'shorter answers verbosity'],
    [apps, 'mcp_app_views', 'trusted server previews'],
  ]) {
    expect(checked(label)).toBe('false');
    expect(toggle(label).disabled).toBe(false);
    expect(note(label)).toContain('across projects');
    expect(paletteSettings('settings ' + term)[0]).toMatchObject({ tab: 'preferences', label });
    expect(searchSettings(keywords).flat()[0]?.label).toBe(label);
    expect(settingsTarget(container, label)).toBe(toggle(label).closest('.settings-pref-row'));
  }
  for (const word of ['direct Anthropic', 'adaptive thinking', 'effort', 'beta', 'summaries']) {
    expect(note(titles)).toContain(word);
    expect(note(updates)).toContain(word);
  }
  expect(note(titles)).toContain('still apply on other eligible models');
  for (const word of ['shorter answers', 'direct OpenAI Responses API', 'Reasoning effort stays the same', 'Custom gateways']) {
    expect(note(concise)).toContain(word);
  }
  for (const word of ['priority over titles', 'Fable 5/5.1/5.2', 'Mythos 5.1/5.2', 'Opus 5.5/5.6', 'Sonnet 5.5/5.6']) {
    expect(note(updates)).toContain(word);
    if (word !== 'priority over titles') expect(searchSettings(word).flat()[0]?.label).toBe(updates);
  }
  expect(paletteSettings('settings updates')[0]).toMatchObject({ tab: 'about', label: 'Updates' });
  for (const word of ['WebSocket', 'OpenAI Responses API', 'gateways use HTTP', 'reloads', 'idle']) {
    expect(note(socket)).toContain(word);
  }
  for (const word of ['desktop', 'trusted MCP', 'same server', 'network', 'tools']) expect(note(apps)).toContain(word);
  expect(searchSettings('MCP Apps').flat()[0]?.label).toBe(apps);
  expect(save).not.toHaveBeenCalled();
});

it.each([
  { label: titles, key: 'anthropic_thinking_titles', veto: 'thinking_titles_blocked', sibling: apps },
  { label: updates, key: 'anthropic_thinking_updates', veto: 'thinking_updates_blocked', sibling: titles },
  { label: apps, key: 'mcp_app_views', veto: 'mcp_app_views_blocked', sibling: titles },
  { label: socket, key: 'openai_responses_websocket', veto: 'openai_responses_websocket_blocked', sibling: apps },
  { label: concise, key: 'openai_concise_responses', veto: 'openai_concise_responses_blocked', sibling: socket },
])('saves only $key under its reviewed workspace and honors vetoes', async ({ label, key, veto, sibling }) => {
  await mount();
  let finish!: (saved: SettingsOverview) => void;
  save.mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
  await click(label);
  expect(save).toHaveBeenCalledExactlyOnceWith({
    workspacePath: snapshot().workspace_path, feature: key, enabled: true,
  });
  expect(checked(label)).toBe('false');
  for (const option of [titles, updates, apps, socket, concise, 'Chat handoffs', 'OpenAI classifications', 'Local artifacts', 'Format on edit']) {
    expect(toggle(option).disabled).toBe(true);
    await click(option);
  }
  expect(save).toHaveBeenCalledTimes(1);
  await act(async () => finish({
    ...settings, local_artifacts: true, mcp_app_views: true, anthropic_thinking_titles: true,
    openai_responses_websocket: true, openai_concise_responses: true, anthropic_thinking_updates: true, [veto]: true,
  }));
  expect(checked(label)).toBe('true');
  expect(note(label)).toContain('disabled in this project');
  expect(checked(sibling)).toBe('false');
  if (label !== socket) expect(checked(socket)).toBe('false');
  if (label !== concise) expect(checked(concise)).toBe('false');
  if (label !== updates) expect(checked(updates)).toBe('false');
  expect(checked('Local artifacts')).toBe('false');
  save.mockResolvedValueOnce(settings);
  await click(label);
  expect(save).toHaveBeenLastCalledWith({
    workspacePath: snapshot().workspace_path, feature: key, enabled: false,
  });
  expect(checked(label)).toBe('false');
  expect(note(label)).not.toContain('disabled in this project');
});

it('retains titles, active effort and prompt privacy while progress updates are saved or refused', async () => {
  settings.anthropic_thinking_titles = true;
  await mount();
  const confirmed = { ...settings, anthropic_thinking_updates: true };
  save.mockRejectedValueOnce(new Error('private config contents'))
    .mockResolvedValueOnce({ ...confirmed, thinking_updates_blocked: undefined })
    .mockResolvedValueOnce({ ...confirmed, anthropic_thinking_updates: 'true' })
    .mockResolvedValueOnce(settings)
    .mockResolvedValueOnce(confirmed);
  for (let attempt = 0; attempt < 4; attempt++) {
    await click(updates);
    expect(checked(updates)).toBe('false');
    expect(checked(titles)).toBe('true');
    expect(container.textContent).toContain('Could not save Claude progress updates');
    expect(container.textContent).not.toContain('private config');
  }
  await click(updates);
  expect(checked(updates)).toBe('true');
  expect(checked(titles)).toBe('true');
  expect(container.textContent).not.toContain('Could not save');
  expect(host.invoke.mock.calls.some(([cmd]) => ['set_model', 'set_reasoning_effort'].includes(cmd))).toBe(false);
  expect(localStorage.getItem(PREFS_STORAGE_KEY) ?? '').not.toContain('anthropic_thinking_updates');
});

it.each(['approved', 'failed'])('does not accept a stale %s progress save after reopening Settings', async result => {
  await mount();
  let finish!: (saved: SettingsOverview) => void;
  let fail!: (error: Error) => void;
  save.mockReturnValueOnce(new Promise((resolve, reject) => { finish = resolve; fail = reject; }));
  toggle(updates).focus();
  await click(updates);
  settings = { ...overview, anthropic_thinking_updates: true, thinking_updates_blocked: true };
  await open();
  const search = container.querySelector<HTMLInputElement>('[aria-label="Search settings"]')!;
  act(() => search.focus());
  await act(async () => {
    if (result === 'approved') finish({ ...settings, thinking_updates_blocked: false });
    else fail(new Error('private config details'));
  });
  expect(document.activeElement).toBe(search);
  expect(checked(updates)).toBe('true');
  expect(note(updates)).toContain('disabled in this project');
  expect(container.textContent).not.toContain('Could not save');
  expect(save).toHaveBeenCalledTimes(1);
});

it('leaves WebSocket off when a save omits the project veto or confirms a different value', async () => {
  await mount();
  save.mockResolvedValueOnce({ ...settings, openai_responses_websocket: true, openai_responses_websocket_blocked: undefined })
    .mockResolvedValueOnce(settings)
    .mockResolvedValueOnce({ ...settings, openai_responses_websocket: true });
  for (let attempt = 0; attempt < 2; attempt++) {
    await click(socket);
    expect(checked(socket)).toBe('false');
    expect(container.textContent).toContain('Could not save OpenAI Responses WebSocket');
  }
  await click(socket);
  expect(checked(socket)).toBe('true');
  expect(container.textContent).not.toContain('Could not save');
  expect(checked('OpenAI classifications')).toBe('false');
});

it('retains a saved choice on errors or incomplete replies and never exposes native details', async () => {
  settings.mcp_app_views = true;
  await mount();
  save.mockRejectedValueOnce(new Error('private config data'))
    .mockResolvedValueOnce({ ...overview, mcp_app_views_blocked: undefined })
    .mockResolvedValueOnce({ ...overview, mcp_app_views_blocked: true })
    .mockResolvedValueOnce(settings)
    .mockResolvedValueOnce(overview);
  for (let attempt = 0; attempt < 4; attempt++) {
    await click(apps);
    expect(checked(apps)).toBe('true');
    expect(container.textContent).toContain('Could not save MCP App previews');
    expect(container.textContent).not.toContain('private config data');
  }
  await click(apps);
  expect(checked(apps)).toBe('false');
  expect(container.textContent).not.toContain('Could not save');
});

it('rechecks effective project state if the settings overview changes during a save', async () => {
  await mount();
  let finish!: (saved: SettingsOverview) => void;
  save.mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
  await click(titles);
  settings = { ...overview, anthropic_thinking_titles: true };
  await open();
  await act(async () => finish({ ...settings, thinking_titles_blocked: true }));
  expect(checked(titles)).toBe('true');
  expect(note(titles)).not.toContain('disabled in this project');
});

it.each(['missing', 'partial', 'malformed', 'running', 'background'])('keeps unavailable switches inert for %s state', async (state) => {
  if (state === 'missing') {
    delete settings.anthropic_thinking_titles;
    delete settings.anthropic_thinking_updates;
    delete settings.mcp_app_views;
    delete settings.openai_responses_websocket;
    delete settings.openai_concise_responses;
  }
  if (state === 'partial') {
    delete settings.mcp_app_views_blocked;
    delete settings.openai_responses_websocket_blocked;
    delete settings.openai_concise_responses_blocked;
    delete settings.thinking_titles_blocked;
    delete settings.thinking_updates_blocked;
  }
  if (state === 'malformed') {
    settings.thinking_titles_blocked = true;
    settings.thinking_updates_blocked = true;
    settings.mcp_app_views_blocked = true;
    settings.openai_responses_websocket_blocked = true;
    settings.openai_concise_responses_blocked = true;
  }
  await mount(state === 'background' ? {
    sessions: [session(), session({ id: SESSION_ID_2 })],
    running_session_ids: [SESSION_ID_2], running_session_id: SESSION_ID_2,
  } : { busy: state === 'running' });
  if (['missing', 'partial', 'malformed'].includes(state)) {
    expect(note(updates)).toContain('Refresh Settings or update TruongCode');
  }
  for (const label of [titles, updates, apps, socket, concise]) {
    expect(toggle(label).disabled).toBe(true);
    await click(label);
  }
  expect(save).not.toHaveBeenCalled();
});

it.each([false, true])('restores disabled switch focus only before another action (intervening action %s)', async (moved) => {
  await mount();
  let finish!: (saved: SettingsOverview) => void;
  save.mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
  const button = toggle(apps);
  button.focus();
  await click(apps);
  expect(button.disabled).toBe(true);
  button.blur();
  if (moved) {
    const panel = container.querySelector<HTMLElement>('.settings-tab-panel')!;
    panel.focus();
    panel.blur();
  }
  await act(async () => finish({ ...settings, mcp_app_views: true }));
  expect(button.disabled).toBe(false);
  expect(document.activeElement).toBe(moved ? document.body : button);
});

const defaults: CompactionSettings = {
  model: null, automatic: true, background: false, keep_tokens: null, buffer: null, native_models: [],
};
function summaries(saved = defaults, effective = saved, available = true): SettingsOverview {
  return { ...overview, compaction: {
    saved, effective, model_available: available, window: 131072, trigger_tokens: 96000,
    native_routes: [], native_available: [], native_active: false, native_ready: false, native_hidden: false,
  } };
}
const card = () => container.querySelector<HTMLElement>('[data-compaction-card]')!;
const modelsPage = () => act(async () => document.getElementById('settings-tab-models')!.click());
const roleModel = (kind: string) => container.querySelector<HTMLSelectElement>('#settings-' + kind + '-model')!;
const modelScope = (kind: string) =>
  document.getElementById(roleModel(kind).getAttribute('aria-describedby')!)!.textContent!;
const chooseRole = (kind: string, value: string) => act(async () => {
  const field = roleModel(kind);
  field.value = value;
  field.dispatchEvent(new Event('change', { bubbles: true }));
});
const projectModels = { workspace: project, title: true, explore: false, general: true };

it('labels global model defaults and announces only verified project declarations for each role', async () => {
  const id = model().id;
  settings = { ...settings, title_model: id, subagent_model: id, project_model_overrides: projectModels };
  await mount();
  await modelsPage();
  for (const kind of ['title', 'subagent', 'general']) {
    expect(modelScope(kind)).toContain('Global default');
    expect(modelScope(kind)).not.toContain('Projects can override');
    expect(modelScope(kind).includes('takes precedence')).toBe(kind !== 'subagent');
  }
  expect(roleModel('title').value).toBe(id);
  expect(roleModel('general').value).toBe('');
  expect(roleModel('title').disabled).toBe(false);
  await chooseRole('title', id);
  await chooseRole('general', '');
  expect(save).not.toHaveBeenCalled();

  for (const [kind, label] of [['title', 'title generation'], ['subagent', 'Explore subagents'], ['general', 'General subagents']]) {
    const value = roleModel(kind).value ? null : id;
    settings = { ...settings, [kind + '_model']: value };
    save.mockResolvedValueOnce(settings);
    await chooseRole(kind, value ?? '');
    expect(host.invoke).toHaveBeenCalledWith('set_' + kind + '_model', { model: value });
    expect(document.body.textContent).toContain('as the global default for ' + label);
    expect(roleModel(kind).value).toBe(value ?? '');
    expect(modelScope(kind).includes('takes precedence')).toBe(kind !== 'subagent');
  }
  expect(save).toHaveBeenCalledTimes(3);
});

it('uses neutral scope guidance for older, invalid and unrelated project reviews', async () => {
  await mount();
  for (const review of [undefined, null, { ...projectModels, workspace: '/other/private' },
    { ...projectModels, general: undefined }, { ...projectModels, title: 'private' }]) {
    settings = { ...settings, project_model_overrides: review as SettingsOverview['project_model_overrides'] };
    await open();
    await modelsPage();
    for (const kind of ['title', 'subagent', 'general']) {
      expect(modelScope(kind)).toContain('Projects can override');
      expect(modelScope(kind)).not.toContain('takes precedence');
      expect(roleModel(kind).disabled).toBe(false);
    }
    expect(container.textContent).not.toContain('/other/private');
  }
  expect(save).not.toHaveBeenCalled();
});

it('keeps the newer role and project review when a global model save finishes after a refresh', async () => {
  settings = { ...settings, project_model_overrides: projectModels };
  await mount();
  await modelsPage();
  let finish!: (saved: SettingsOverview) => void;
  save.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  await chooseRole('general', model().id);
  expect(roleModel('title').disabled).toBe(true);
  settings = { ...settings, project_model_overrides: { ...projectModels, general: false, explore: true } };
  await open();
  await modelsPage();
  const search = container.querySelector<HTMLInputElement>('input[aria-label="Search models"]')!;
  act(() => search.focus());
  await act(async () => finish({ ...settings, general_model: model().id, project_model_overrides: projectModels }));
  expect(roleModel('general').value).toBe('');
  expect(roleModel('general').disabled).toBe(false);
  expect(modelScope('general')).not.toContain('takes precedence');
  expect(modelScope('subagent')).toContain('takes precedence');
  expect(document.body.textContent).not.toContain('as the global default for General');
  expect(document.activeElement).toBe(search);
  expect(save).toHaveBeenCalledTimes(1);
});

const select = () => card().querySelector<HTMLSelectElement>('#compaction-model')!;
const choose = (id: string) => act(() => {
  select().value = id;
  select().dispatchEvent(new Event('change', { bubbles: true }));
});
const field = (index: number) => card().querySelectorAll('input')[index];
const enter = (index: number, value: string) => act(() => setFieldValue(field(index), value, value.length));
const action = (text: string) => Array.from(card().querySelectorAll('button')).find((b) => b.textContent === text)!;
const apply = () => action('Save defaults');

it('reviews a global summary route and token budget before a single workspace-bound save', async () => {
  settings = summaries();
  await mount();
  await modelsPage();
  const label = 'Conversation summaries';
  expect(paletteSettings('summary model')[0]).toMatchObject({ tab: 'models', label });
  expect(searchSettings('compaction buffer').flat()[0]?.label).toBe(label);
  expect(settingsTarget(container, label)).toBe(card().querySelector('.settings-card-title'));
  expect(card().textContent).toContain('Explore model');
  expect(apply().disabled).toBe(true);
  choose('claude-sonnet-4-5');
  expect(card().textContent).toContain('receives conversation content');
  expect(card().textContent).toContain('may charge');
  await click('Prepare summaries in the background');
  enter(0, '0');
  enter(1, '12.50%');
  const next = { ...defaults, background: true, model: 'claude-sonnet-4-5', keep_tokens: 0, buffer: '12.5%' };
  expect(card().querySelector('[data-compaction-preview]')?.textContent).not.toContain('12.5%');
  expect(save).not.toHaveBeenCalled();
  let finish!: (saved: SettingsOverview) => void;
  save.mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
  const count = () => host.invoke.mock.calls.filter(([name]) => name === 'bootstrap').length;
  const before = count();
  await act(async () => { apply().click(); apply().click(); });
  expect(select().disabled).toBe(true);
  expect(container.querySelector<HTMLSelectElement>('#settings-title-model')!.disabled).toBe(true);
  expect(save).toHaveBeenCalledExactlyOnceWith({ workspacePath: '/work/demo', expected: defaults, settings: next });
  settings = summaries(next);
  await act(async () => finish(settings));
  expect(count()).toBeGreaterThan(before);
  expect(apply().disabled).toBe(true);
  expect(select().disabled).toBe(false);
  expect(field(1).value).toBe('12.5%');
  expect(card().querySelector('[data-compaction-preview]')?.textContent).toContain('12.5%');
  expect(card().textContent).toContain('Saved global summary settings.');
});

it('explains project restrictions, keeps manual choices and resets an unavailable model', async () => {
  const previous = { ...defaults, model: 'missing-model', background: true, buffer: 0 };
  settings = summaries(previous, { ...defaults, automatic: false, keep_tokens: 4096 }, false);
  await mount();
  await modelsPage();
  expect(select().value).toBe('missing-model');
  expect(field(1).value).toBe('0');
  expect(card().textContent).toContain('saved model is unavailable');
  expect(card().textContent).toContain('Project settings override automatic summaries');
  expect(card().textContent).toContain('Manual summaries');
  choose('');
  await click('Automatic summaries');
  expect(toggle('Prepare summaries in the background').disabled).toBe(true);
  expect(checked('Prepare summaries in the background')).toBe('true');
  enter(1, '');
  const next = { ...defaults, automatic: false, background: true };
  save.mockResolvedValueOnce(summaries(next, { ...next, background: false }));
  await act(async () => apply().click());
  expect(save).toHaveBeenCalledExactlyOnceWith({ workspacePath: '/work/demo', expected: previous, settings: next });
  expect(card().textContent).not.toContain('saved model is unavailable');
});

it('keeps failed edits local and requires review when saved summary settings changed elsewhere', async () => {
  settings = summaries();
  await mount();
  await modelsPage();
  enter(1, '100%');
  expect(field(1).getAttribute('aria-invalid')).toBe('true');
  expect(apply().disabled).toBe(true);
  enter(1, '4000');
  enter(0, '4294967296');
  expect(field(0).getAttribute('aria-invalid')).toBe('true');
  expect(apply().disabled).toBe(true);
  enter(0, '500');
  save.mockRejectedValueOnce(new Error('private config path'));
  settings = summaries({ ...defaults, keep_tokens: 200 });
  await act(async () => apply().click());
  expect(save).toHaveBeenCalledTimes(1);
  expect(card().textContent).not.toContain('private config path');
  expect(field(0).value).toBe('500');
  expect(field(1).value).toBe('4000');
  expect(apply().disabled).toBe(true);
  await act(async () => action('Use latest').click());
  expect(field(0).value).toBe('200');
  expect(field(1).value).toBe('');
  expect(apply().disabled).toBe(true);
});

it('refuses to write guessed compaction defaults to an older host', async () => {
  await mount();
  await modelsPage();
  expect(card().textContent).toContain('Summary settings are unavailable');
  expect(select()).toBeNull();
  settings = summaries();
  await act(async () => action('Retry').click());
  expect(select().value).toBe('');
  expect(save).not.toHaveBeenCalled();
});

it('blocks summary preference changes while another session is running', async () => {
  settings = summaries();
  await mount({ running_session_ids: [SESSION_ID_2] });
  await modelsPage();
  expect(toggle('Automatic summaries').disabled).toBe(true);
  expect(select().disabled).toBe(true);
  expect(field(0).disabled).toBe(true);
  expect(apply().disabled).toBe(true);
  expect(save).not.toHaveBeenCalled();
});

it('edits a budget without changing an unavailable route and refuses a mismatched save receipt', async () => {
  const previous = { ...defaults, model: 'unavailable' };
  settings = summaries(previous, defaults, false);
  await mount();
  await modelsPage();
  enter(1, '0');
  save.mockResolvedValueOnce(summaries({ ...defaults, buffer: 0 }));
  await act(async () => apply().click());
  expect(save).toHaveBeenCalledExactlyOnceWith({
    workspacePath: '/work/demo', expected: previous, settings: { ...previous, buffer: 0 },
  });
  expect(select().value).toBe('unavailable');
  expect(field(1).value).toBe('0');
  expect(card().textContent).toContain('Could not confirm the save');
  expect(card().textContent).not.toContain('Saved global summary settings.');
  await act(async () => action('Discard edits').click());
  expect(select().value).toBe('unavailable');
  expect(field(1).value).toBe('');
});

it('ignores an abandoned draft when a pending summary save finishes behind a later settings visit', async () => {
  settings = summaries();
  await mount();
  await modelsPage();
  enter(1, '0');
  let finish!: (saved: SettingsOverview) => void;
  save.mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
  await act(async () => apply().click());
  settings = summaries({ ...defaults, buffer: 512 });
  await act(async () => document.getElementById('settings-tab-preferences')!.click());
  await modelsPage();
  expect(field(1).value).toBe('512');
  expect(apply().disabled).toBe(true);
  await act(async () => finish(summaries({ ...defaults, buffer: 0 })));
  expect(field(1).value).toBe('512');
  expect(apply().disabled).toBe(true);
  expect(card().textContent).not.toContain('Saved global summary settings.');
  expect(save).toHaveBeenCalledTimes(1);
});

it('shows exact release routes in all four assignments and the matching visibility switches', async () => {
  const release = { name: 'Série 3.1', family: 'family-one', released: '2024-02-29' };
  const first = model({ id: 'route-one', provider: 'openai', release });
  const second = model({ id: 'route-two', provider: 'openai', release });
  const saved = { ...defaults, model: second.id };
  settings = summaries(saved);
  settings.compaction!.native_available = [first.id, second.id];
  settings.compaction!.native_routes = [first, second].map(({ id: model }) => ({
    model, provider: 'openai', ready: false, active: false,
  }));
  await mount({ models: [first, second] });
  await modelsPage();
  const query = container.querySelector<HTMLInputElement>('input[aria-label="Search models"]')!;
  act(() => setFieldValue(query, 'série', 5));
  expect(container.querySelectorAll('[data-model]')).toHaveLength(2);
  for (const route of [first.id, second.id]) {
    const expected = release.name + ' · ' + route;
    for (const id of ['settings-title-model', 'settings-subagent-model', 'settings-general-model', 'compaction-model']) {
      const option = container.querySelector<HTMLOptionElement>('#' + id + ' option[value="' + route + '"]')!;
      expect(option.textContent).toBe(expected);
      expect(option.title).toBe(route);
    }
    const row = container.querySelector('[data-model="' + route + '"]')!;
    expect(row.querySelector('.settings-model-name')?.textContent).toBe('OpenAI / ' + release.name);
    expect(row.querySelector('.settings-model-id')?.textContent).toBe(route);
    expect(toggle('Native compaction for ' + expected)).not.toBeNull();
    expect(checked('Show OpenAI / ' + expected + ' in the model picker')).toBe('true');
  }
  expect(select().value).toBe(second.id);
  expect(select().title).toBe(second.id);
  choose(first.id);
  expect(select().value).toBe(first.id);
  expect(select().title).toBe(first.id);
  await click('Show OpenAI / ' + release.name + ' · ' + first.id + ' in the model picker');
  expect(container.querySelector('[data-model="route-one"]')?.classList.contains('is-hidden')).toBe(true);
  expect(container.querySelector('[data-model="route-two"]')?.classList.contains('is-hidden')).toBe(false);
  expect(save).not.toHaveBeenCalled();
});

it('keeps the role ID limit local to Explore and General, without clipping longer catalog IDs', async () => {
  const limit = 'r'.repeat(SUBAGENT_MODEL_MAX_CHARS);
  const long = limit + 'z';
  settings = summaries();
  await mount({ models: [model({ id: limit }), model({ id: long })] });
  await modelsPage();
  for (const [id, validate] of [
    ['settings-subagent-model', validateSubagentModel], ['settings-general-model', validateGeneralModel],
  ] as const) {
    const field = container.querySelector<HTMLSelectElement>('#' + id)!;
    expect(field.options[1].disabled).toBe(false);
    expect(field.options[2].disabled).toBe(true);
    expect(field.options[2].value).toBe(long);
    expect(field.options[2].textContent).toContain(validate(long));
    expect(field.options[2].title).toBe(validate(long));
  }
  for (const id of ['settings-title-model', 'compaction-model']) {
    const choices = container.querySelector<HTMLSelectElement>('#' + id)!.options;
    expect(choices[2].value).toBe(long);
    expect(choices[2].disabled).toBe(false);
  }
  expect(save).not.toHaveBeenCalled();
});

it('uses the same first declaration for each model role, group search and provider-wide visibility', async () => {
  const first = model({ id: 'shared', provider: 'openai' });
  const later = model({ id: 'shared', provider: 'anthropic', input_media: { pdf: 'gateway' } });
  const distinct = model({ id: 'distinct', provider: 'anthropic' });
  settings = summaries();
  await mount({ models: [first, later, distinct] });
  await modelsPage();
  for (const id of ['settings-title-model', 'settings-subagent-model', 'settings-general-model', 'compaction-model']) {
    const options = container.querySelectorAll('#' + id + ' option[value="shared"]');
    expect(options).toHaveLength(1);
    expect(options[0].parentElement?.getAttribute('label')).toBe('OpenAI');
  }
  choose('shared');
  expect(card().textContent).toContain('OpenAI receives conversation content');
  expect(apply().disabled).toBe(false);
  expect(container.querySelectorAll('[data-model="shared"]')).toHaveLength(1);
  const query = container.querySelector<HTMLInputElement>('input[aria-label="Search models"]')!;
  act(() => setFieldValue(query, 'gateway', 7));
  expect(container.querySelectorAll('[data-model]')).toHaveLength(0);
  act(() => setFieldValue(query, 'Anthropic', 9));
  expect(container.querySelector('[data-model="distinct"]')).not.toBeNull();
  expect(container.querySelector('[data-model="shared"]')).toBeNull();
  await click('Hide all Anthropic models');
  act(() => setFieldValue(query, '', 0));
  expect(container.querySelector('[data-model="distinct"]')?.classList.contains('is-hidden')).toBe(true);
  expect(container.querySelector('[data-model="shared"]')?.classList.contains('is-hidden')).toBe(false);
  expect(select().value).toBe('shared');
  expect(save).not.toHaveBeenCalled();
});

const searchModels = (text: string) => act(() => setFieldValue(
  container.querySelector<HTMLInputElement>('input[aria-label="Search models"]')!, text, text.length,
));
const modelCostFilter = (price: string) => act(() => {
  const control = container.querySelector<HTMLSelectElement>('.settings-model-price')!;
  control.value = price;
  control.dispatchEvent(new Event('change', { bubbles: true }));
});
const listed = () => Array.from(container.querySelectorAll<HTMLElement>('[data-model]'), (row) => row.dataset.model);
const hiddenModels = () => loadPreferences().hiddenModels;
const family = { name: 'Nimbus', family: 'Série', released: '2025-02-06' };

it('limits filtered visibility to matching IDs and distinguishes unknown costs from free', async () => {
  const main = model({ id: 'one', release: family });
  const free = model({ id: 'two', release: family, input_cost_per_mtok: 0, output_cost_per_mtok: 0 });
  const unknown = { ...free, pricing_unknown: true, id: 'three' };
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ hiddenModels: ['different', 'unavailable'] }));
  await mount({ models: [main, free, unknown, model({ id: 'different' }), model({ id: 'foreign', provider: 'openai' })] });
  await modelsPage();
  searchModels('nimbus');
  expect(listed()).toEqual(['one', 'two', 'three']);
  expect(container.querySelector('.settings-model-actions .button-quiet')).toBeNull();
  expect(toggle('Hide all Anthropic models')).toBeNull();
  await click('Hide 3 matching Anthropic models');
  expect(hiddenModels()).toEqual(['different', 'unavailable', 'one', 'two', 'three']);
  modelCostFilter('free');
  expect(listed()).toEqual(['two']);
  expect(container.querySelector('.settings-model-cost')?.textContent).toBe('Free');
  await click('Show 1 matching Anthropic model');
  expect(hiddenModels()).toEqual(['different', 'unavailable', 'one', 'three']);
  modelCostFilter('unknown');
  expect(listed()).toEqual(['three']);
  expect(container.querySelector('.settings-model-cost')?.textContent).toBe('Unknown price');
  await click('Show 1 matching Anthropic model');
  modelCostFilter('priced');
  expect(listed()).toEqual(['one']);
  expect(checked('Show 1 matching Anthropic model')).toBe('false');
  searchModels('missing');
  expect(listed()).toEqual([]);
  await act(async () => container.querySelector<HTMLButtonElement>('.settings-models-empty button')!.click());
  expect(listed()).toEqual(['one', 'two', 'three', 'different', 'foreign']);
  expect(document.activeElement?.getAttribute('aria-label')).toBe('Search models');
  await act(async () => container.querySelector<HTMLButtonElement>('.settings-model-actions .button-quiet')!.click());
  expect(hiddenModels()).toEqual(['unavailable']);
  expect(save).not.toHaveBeenCalled();
});

it('keeps keyboard folds separate from temporary search results and pages through large groups', async () => {
  const models = Array.from({ length: 145 }, (_, i) => model({ id: 'route-' + i, release: family }));
  await mount({ models });
  await modelsPage();
  const header = () => toggle('Anthropic models');
  const key = (key: string, metaKey = false) => act(() => {
    header().dispatchEvent(new KeyboardEvent('keydown', { key, metaKey, bubbles: true, cancelable: true }));
  });
  expect(listed()).toHaveLength(64);
  header().focus();
  key('ArrowLeft', true);
  expect(header().getAttribute('aria-expanded')).toBe('true');
  key('ArrowLeft');
  expect(document.activeElement).toBe(header());
  expect(header().getAttribute('aria-expanded')).toBe('false');
  expect(listed()).toEqual([]);
  searchModels('Nimbus');
  expect(listed()).toHaveLength(64);
  await click('Next page of Anthropic models');
  expect(listed()[0]).toBe('route-64');
  await act(async () => container.querySelector<HTMLButtonElement>('.settings-next-models')!.click());
  expect(document.activeElement?.getAttribute('aria-label')).toBe('Page of Anthropic models');
  expect(listed().at(-1)).toBe('route-144');
  await click('Show Anthropic / Nimbus · route-144 in the model picker');
  expect(hiddenModels()).toEqual(['route-144']);
  expect(listed()[0]).toBe('route-128');
  await click('Show all Anthropic models');
  expect(hiddenModels()).toEqual([]);
  await click('Hide all Anthropic models');
  expect(hiddenModels()).toEqual(models.map((entry) => entry.id));
  searchModels('');
  expect(listed()).toEqual([]);
  key('ArrowRight');
  expect(listed()[0]).toBe('route-0');
  expect(checked('Show Anthropic / Nimbus · route-0 in the model picker')).toBe('false');
  await click('Next page of Anthropic models');
  searchModels('Nimbus');
  expect(listed()[0]).toBe('route-0');
  searchModels('');
  expect(listed()[0]).toBe('route-64');
  expect(save).not.toHaveBeenCalled();
});

it('keeps folded provider sections and actions distinct when friendly labels collide', async () => {
  await mount({ models: [model({ id: 'route-a', provider: 'my-ai' }), model({ id: 'route-b', provider: 'my_ai' })] });
  await modelsPage();
  await click('MY AI · my-ai models');
  expect(listed()).toEqual(['route-b']);
  await click('Hide all MY AI · my_ai models');
  expect(hiddenModels()).toEqual(['route-b']);
});

it('keeps busy visibility controls inert while still allowing inspection', async () => {
  await mount({ busy: true, models: [model({ id: 'route', release: family })] });
  await modelsPage();
  searchModels('Nimbus');
  for (const label of ['Hide all Anthropic models', 'Show Anthropic / Nimbus · route in the model picker']) {
    expect(toggle(label).disabled).toBe(true);
    await click(label);
  }
  await click('Anthropic models');
  expect(listed()).toEqual([]);
  expect(hiddenModels()).toEqual([]);
});

it('keeps visibility unchanged if this device cannot save the reviewed choice', async () => {
  await mount({ models: [model({ id: 'route', release: family })] });
  await modelsPage();
  const blocked = vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => { throw new Error('storage details'); });
  try {
    await click('Hide all Anthropic models');
    expect(checked('Hide all Anthropic models')).toBe('true');
    expect(hiddenModels()).toEqual([]);
    expect(document.body.textContent).toContain('Could not save model visibility');
    expect(document.body.textContent).not.toContain('storage details');
  } finally {
    blocked.mockRestore();
  }
  await click('Hide all Anthropic models');
  expect(hiddenModels()).toEqual(['route']);
});

it('cannot toggle an ID that changed its serving provider after rendering', async () => {
  const item = model({ id: 'route', release: family });
  await mount({ models: [item] });
  await modelsPage();
  item.provider = 'other';
  await click('Show Anthropic / Nimbus · route in the model picker');
  await click('Hide all Anthropic models');
  expect(hiddenModels()).toEqual([]);
  expect(save).not.toHaveBeenCalled();
});

it('asks again for a changed update and sends only the version shown under Restart', async () => {
  const changed = 'The available release changed. Check for updates again before installing.';
  checkRelease
    .mockResolvedValueOnce({ available: true, version: '1.0.1', notes: 'First build' })
    .mockResolvedValueOnce({ available: true, version: '1.0.2', notes: 'Another build' });
  installRelease.mockRejectedValueOnce(changed).mockRejectedValueOnce('Download interrupted');
  await mount();
  await act(async () => document.getElementById('settings-tab-about')!.click());
  const button = (label: string) => Array.from(container.querySelectorAll('button'))
    .find((node) => node.textContent?.trim() === label);
  const press = (label: string) => act(async () => {
    const target = button(label);
    expect(target?.disabled, label).toBe(false);
    target!.click();
  });
  await press('Check for Updates');
  await press('Download & Install Update');
  const confirmation = () => container.querySelector('.update-confirm')!.textContent;
  expect(confirmation()).toContain('Restart and install v1.0.1?');
  expect(confirmation()).toContain('Unsent attachments and quotes');
  await press('Cancel');
  expect(installRelease).not.toHaveBeenCalled();
  await press('Download & Install Update');
  await press('Restart & Install');
  expect(installRelease).toHaveBeenCalledExactlyOnceWith({ expectedVersion: '1.0.1' });
  expect(container.textContent).toContain(changed);
  expect(button('Try install again')).toBeUndefined();
  expect(button('Restart & Install')).toBeUndefined();
  await press('Check for Updates');
  await press('Download & Install Update');
  expect(confirmation()).toContain('Restart and install v1.0.2?');
  expect(installRelease).toHaveBeenCalledTimes(1);
  await press('Restart & Install');
  expect(installRelease).toHaveBeenNthCalledWith(2, { expectedVersion: '1.0.2' });
  expect(button('Try install again')?.disabled).toBe(false);
  expect(container.textContent).toContain('Download interrupted');
});

it('keeps native compaction per model, explains billing and uses one reviewed save', async () => {
  const id = 'gpt-6.3-astra';
  const ids = [id, 'gpt-6-luna'];
  settings = summaries();
  const native = ids.map((model) => ({ model, provider: 'openai', ready: true, active: false }));
  Object.assign(settings.compaction!, { native_routes: native, native_available: ids, native_ready: true, native_hidden: true });
  await mount();
  await modelsPage();
  expect(searchSettings('native compaction').flat()[0]?.label).toBe('Conversation summaries');
  const details = card().querySelector<HTMLDetailsElement>('.compaction-native')!;
  expect(details.open).toBe(false);
  await act(async () => details.querySelector('summary')!.click());
  expect(details.textContent).toContain('billed compaction request');
  expect(details.textContent).toContain('retained input');
  expect(details.textContent).toContain('unavailable models are preserved');
  const controls = () => Array.from(details.querySelectorAll<HTMLButtonElement>('[role=switch]'));
  expect(controls().map((control) => control.getAttribute('aria-checked'))).toEqual(['false', 'false']);
  await act(async () => controls()[0].click());
  expect(controls().map((control) => control.getAttribute('aria-checked'))).toEqual(['true', 'false']);
  expect(save).not.toHaveBeenCalled();
  const next = { ...defaults, native_models: [id] };
  settings = summaries(next);
  Object.assign(settings.compaction!, { native_available: ids, native_ready: true, native_active: true,
    native_routes: [{ ...native[0], active: true }, native[1]] });
  save.mockResolvedValueOnce(settings);
  await act(async () => { apply().click(); apply().click(); });
  expect(save).toHaveBeenCalledExactlyOnceWith({ workspacePath: '/work/demo', expected: defaults, settings: next });
  expect(card().querySelector('[data-compaction-preview]')?.textContent).toContain('Native OpenAI compaction');
  expect(apply().disabled).toBe(true);
});

it('keeps existing native choices removable when a credential is missing', async () => {
  settings = summaries({ ...defaults, native_models: ['gpt-6-luna'] }, defaults);
  const ids = ['gpt-6-luna', 'gpt-6.3-astra'];
  Object.assign(settings.compaction!, { native_available: ids,
    native_routes: ids.map((model) => ({ model, provider: 'openai', ready: false, active: false })) });
  await mount();
  await modelsPage();
  const list = card().querySelector('.compaction-native')!;
  expect(list.textContent).toContain('Connect OpenAI');
  const controls = list.querySelectorAll<HTMLButtonElement>('[role=switch]');
  expect(controls[0].disabled).toBe(false);
  expect(controls[1].disabled).toBe(true);
  await act(async () => controls[0].click());
  expect(apply().disabled).toBe(false);
  expect(save).not.toHaveBeenCalled();
});

it('enables only credentialed summary routes and identifies the active provider', async () => {
  const grok = 'grok-4.7';
  const ids = ['gpt-6.3-astra', grok];
  const saved = { ...defaults, native_models: [grok] };
  settings = summaries(saved);
  Object.assign(settings.compaction!, {
    native_available: ids, native_ready: true, native_active: true,
    native_routes: [
      { model: ids[0], provider: 'openai', ready: false, active: false },
      { model: grok, provider: 'xai', ready: true, active: true },
    ],
  });
  await mount();
  await modelsPage();
  const list = card().querySelector('.compaction-native')!;
  expect(list.textContent).toContain('Connect OpenAI');
  expect(list.textContent).not.toContain('Connect xAI');
  expect(card().querySelector('[data-compaction-preview]')?.textContent).toContain('Native xAI compaction');
  const controls = list.querySelectorAll<HTMLButtonElement>('[role=switch]');
  expect(controls[0].disabled).toBe(true);
  expect(controls[1].disabled).toBe(false);
  await act(async () => controls[1].click());
  expect(controls[1].getAttribute('aria-checked')).toBe('false');
  expect(apply().disabled).toBe(false);
  expect(save).not.toHaveBeenCalled();
});
