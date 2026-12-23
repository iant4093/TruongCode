// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { SettingsOverview, WorkspaceSnapshot } from '../contract';
import { paletteSettings, searchSettings, settingsTarget } from '../lib/settingsSearch';
import { session, snapshot, SESSION_ID_2 } from './fixtures';

const host = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke: host.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const overview: SettingsOverview = {
  config_path: 'config.toml', title_model: null, subagent_model: null, general_model: null,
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
const saveGoogle = vi.fn();
const saveOpenai = vi.fn();
const saveLegacy = vi.fn();
const getOverview = vi.fn();
const toggle = (label = 'Chat handoffs') =>
  container.querySelector<HTMLButtonElement>('button[aria-label="' + label + '"]')!;
const checked = () => toggle().getAttribute('aria-checked');
const open = () => act(async () => {
  window.dispatchEvent(new KeyboardEvent('keydown', { key: ',', ctrlKey: true, cancelable: true }));
});
const click = (label?: string) => act(async () => toggle(label).click());

beforeEach(() => {
  localStorage.clear();
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  Element.prototype.scrollIntoView = vi.fn();
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
  settings = { ...overview };
  save.mockReset();
  saveGoogle.mockReset();
  saveOpenai.mockReset().mockImplementation(({ enabled }) => ({
    ...settings, openai_decisions: enabled, decisions_blocked: false,
  }));
  saveLegacy.mockReset().mockImplementation(({ enabled }) => ({ ...settings, openai_decisions: enabled }));
  getOverview.mockReset().mockImplementation(() => settings);
  host.invoke.mockReset();
});

async function mount(overrides: Partial<WorkspaceSnapshot> = {}) {
  const displayed = snapshot(overrides);
  host.invoke.mockImplementation(async (name: string, args?: { enabled: boolean }) => {
    switch (name) {
      case 'bootstrap': return displayed;
      case 'get_settings_overview': return getOverview();
      case 'set_session_control': return save(args);
      case 'set_openai_decisions': return saveLegacy(args);
      case 'set_openai_decisions_here': return saveOpenai(args);
      case 'set_google_decisions': return saveGoogle(args);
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
    ['new_session', 'load_session', 'send_prompt', 'steer_prompt', 'cancel_turn', 'reply_permission'].includes(name)
  )).toBe(false);
});

const google = 'Google classifications';
const openai = 'OpenAI classifications';
const project = snapshot().workspace_path;
const supported = {
  openai_decisions_workspace: project,
  google_decisions: false, google_decisions_blocked: false, google_decisions_workspace: project,
};
const enabled = (name: string) => toggle(name).getAttribute('aria-checked');
const note = (name: string) => document.getElementById(toggle(name).getAttribute('aria-describedby')!)!.textContent!;

it('makes the Google billing, credential and delegation boundary searchable before consent', async () => {
  settings = { ...settings, ...supported };
  await mount();
  for (const term of ['Gemini Decision 2', 'google_decisions', 'decision 1', 'google classify']) {
    expect(searchSettings(term).flat()[0]).toMatchObject({ label: google, tab: 'preferences' });
  }
  expect(paletteSettings('settings Gemini')[0]).toMatchObject({ label: google, tab: 'preferences' });
  expect(settingsTarget(container, google)).toBe(toggle(google).closest('.settings-pref-row'));
  for (const name of [openai, google]) {
    expect(enabled(name)).toBe('false');
    expect(toggle(name).disabled).toBe(false);
    for (const text of ['separately billed', 'text or JSON', 'Accept all', 'Subagents permission', 'Off by default']) {
      expect(note(name)).toContain(text);
    }
  }
  for (const text of ['direct Google', 'Google key', 'Gemini Decision 2', 'Gemini Decision 1', 'never fall back']) {
    expect(note(google)).toContain(text);
  }
  expect(note(openai)).toContain('OpenAI key');
  expect(saveGoogle).not.toHaveBeenCalled();
  expect(saveOpenai).not.toHaveBeenCalled();
  expect(host.invoke.mock.calls.some(([name]) => name === 'set_openai_decisions')).toBe(false);
});

it('serializes both paid controls and updates only the chosen switch and its own veto', async () => {
  settings = { ...settings, ...supported };
  await mount();
  let finish!: (reply: SettingsOverview) => void;
  saveGoogle.mockReturnValueOnce(new Promise((resolve) => { finish = resolve; })).mockResolvedValueOnce(settings);
  const button = toggle(google);
  button.focus();
  await click(google);
  button.blur();
  for (const option of [google, openai, 'Chat handoffs', 'Format on edit', 'Local artifacts']) {
    expect(toggle(option).disabled).toBe(true);
    await click(option);
  }
  expect(saveGoogle).toHaveBeenCalledExactlyOnceWith({ workspacePath: project, enabled: true });
  expect(enabled(google)).toBe('false');
  expect(host.invoke.mock.calls.some(([name]) => name === 'set_openai_decisions')).toBe(false);
  await act(async () => finish({
    ...settings, google_decisions: true, google_decisions_blocked: true,
    openai_decisions: true, decisions_blocked: true, local_artifacts: true,
  }));
  expect(document.activeElement).toBe(button);
  expect(enabled(google)).toBe('true');
  expect(note(google)).toContain('disabled in this project');
  expect(enabled(openai)).toBe('false');
  expect(enabled('Local artifacts')).toBe('false');
  await click(openai);
  expect(host.invoke).toHaveBeenCalledWith('set_openai_decisions_here', { workspacePath: project, enabled: true });
  expect(saveOpenai).toHaveBeenCalledExactlyOnceWith({ workspacePath: project, enabled: true });
  expect(saveLegacy).not.toHaveBeenCalled();
  expect(enabled(openai)).toBe('true');
  expect(enabled(google)).toBe('true');
  expect(note(google)).toContain('disabled in this project');
  await click(google);
  expect(saveGoogle).toHaveBeenLastCalledWith({ workspacePath: project, enabled: false });
  expect(enabled(google)).toBe('false');
  expect(enabled(openai)).toBe('true');
  expect(note(google)).not.toContain('disabled in this project');
  expect(JSON.stringify(localStorage)).not.toContain('google_decisions');
});

it('rejects malformed or stale Google saves without exposing native errors or changing OpenAI', async () => {
  settings = { ...settings, ...supported, openai_decisions: true };
  const saved = { ...settings, google_decisions: true };
  await mount();
  const invalid = [
    { ...saved, google_decisions_workspace: '/elsewhere' },
    { ...saved, google_decisions_workspace: undefined },
    { ...saved, google_decisions_blocked: undefined },
    { ...saved, google_decisions: 1 },
    settings,
  ];
  saveGoogle.mockRejectedValueOnce(new Error('private config data'));
  for (const value of invalid) saveGoogle.mockResolvedValueOnce(value);
  for (let attempt = 0; attempt <= invalid.length; attempt++) {
    await click(google);
    expect(container.textContent).toContain('Could not save Google classifications.');
    expect(container.textContent).not.toMatch(/private config data|elsewhere/);
    expect(enabled(google)).toBe('false');
    expect(enabled(openai)).toBe('true');
  }
  saveGoogle.mockResolvedValueOnce(saved);
  await click(google);
  expect(enabled(google)).toBe('true');
  expect(container.textContent).not.toContain('Could not save Google classifications.');
});

it('drops an obsolete Google veto on refresh and respects a newer focus destination', async () => {
  settings = { ...settings, ...supported };
  await mount();
  let finish!: (reply: SettingsOverview) => void;
  saveGoogle.mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
  toggle(google).focus();
  await click(google);
  const search = container.querySelector<HTMLInputElement>('#settings-search-input')!;
  search.focus();
  settings = { ...settings, google_decisions: true };
  await open();
  await act(async () => finish({ ...settings, google_decisions_blocked: true }));
  expect(document.activeElement).toBe(search);
  expect(enabled(google)).toBe('true');
  expect(note(google)).not.toContain('disabled in this project');
});

it.each(['legacy', 'wrong owner', 'malformed', 'partial', 'busy', 'background'])(
  'refuses a Google opt-in in %s state without borrowing OpenAI permission', async (mode) => {
    settings = { ...settings, openai_decisions: true };
    if (mode !== 'legacy') Object.assign(settings, supported);
    if (mode === 'wrong owner') Object.assign(settings, { google_decisions: true, google_decisions_workspace: '/other' });
    if (mode === 'malformed') settings.google_decisions_blocked = true;
    if (mode === 'partial') delete settings.google_decisions_blocked;
    await mount(mode === 'background' ? {
      sessions: [session(), session({ id: SESSION_ID_2 })],
      running_session_ids: [SESSION_ID_2], running_session_id: SESSION_ID_2,
    } : { busy: mode === 'busy' });
    expect(enabled(openai)).toBe('true');
    expect(enabled(google)).toBe('false');
    expect(toggle(google).disabled).toBe(true);
    if (mode === 'legacy') expect(note(google)).toContain('Update the desktop app');
    if (mode === 'busy' || mode === 'background') expect(note(google)).toContain('Finish running chats');
    await click(google);
    expect(saveGoogle).not.toHaveBeenCalled();
  },
);

it.each([true, false])('keeps a legacy host usable with veto metadata present = %s', async (veto) => {
  if (!veto) delete settings.decisions_blocked;
  await mount();
  expect(toggle(openai).disabled).toBe(false);
  await click(openai);
  expect(host.invoke).toHaveBeenCalledWith('set_openai_decisions', { enabled: true });
  expect(enabled(openai)).toBe('true');
  await click(openai);
  expect(enabled(openai)).toBe('false');
  expect(saveLegacy.mock.calls).toEqual([[{ enabled: true }], [{ enabled: false }]]);
  expect(saveOpenai).not.toHaveBeenCalled();
  expect(saveGoogle).not.toHaveBeenCalled();
});

it('does not lose a known legacy project veto on a partial save', async () => {
  settings = { ...settings, openai_decisions: true, decisions_blocked: true };
  await mount();
  const incomplete = { ...settings, openai_decisions: false };
  delete incomplete.decisions_blocked;
  saveLegacy.mockResolvedValueOnce(incomplete);
  await click(openai);
  expect(saveLegacy).toHaveBeenCalledExactlyOnceWith({ enabled: false });
  expect(enabled(openai)).toBe('true');
  expect(note(openai)).toContain('This project has disabled classifications.');
  expect(container.textContent).toContain('Could not save OpenAI classifications.');
});

it.each(['foreign', 'null', 'missing', 'invalid veto', 'partial', 'busy', 'background'])(
  'refuses a current host OpenAI request in %s state without trying an older endpoint', async (mode) => {
    settings = { ...settings, ...supported, openai_decisions: true };
    if (mode === 'foreign') settings.openai_decisions_workspace = '/wrong';
    if (mode === 'null') settings = { ...overview, openai_decisions_workspace: null };
    if (mode === 'missing') delete settings.openai_decisions_workspace;
    if (mode === 'invalid veto') Object.assign(settings, { openai_decisions: false, decisions_blocked: true });
    if (mode === 'partial') delete settings.decisions_blocked;
    await mount(mode === 'background' ? {
      sessions: [session(), session({ id: SESSION_ID_2 })],
      running_session_ids: [SESSION_ID_2], running_session_id: SESSION_ID_2,
    } : { busy: mode === 'busy' });
    expect(toggle(openai).disabled).toBe(true);
    if (mode !== 'busy' && mode !== 'background') {
      expect(enabled(openai)).toBe('false');
      expect(note(openai)).toContain('Unavailable');
    }
    await click(openai);
    expect(saveOpenai).not.toHaveBeenCalled();
    expect(saveLegacy).not.toHaveBeenCalled();
  },
);

it('keeps workspace protection across incomplete refreshes and recovers on a matching overview', async () => {
  settings = { ...settings, ...supported };
  await mount();
  expect(toggle(openai).disabled).toBe(false);
  settings = { ...overview, openai_decisions: true };
  await open();
  expect(enabled(openai)).toBe('false');
  expect(toggle(openai).disabled).toBe(true);
  await click(openai);
  expect(saveOpenai).not.toHaveBeenCalled();
  settings = { ...settings, ...supported, decisions_blocked: true };
  await open();
  expect(enabled(openai)).toBe('true');
  expect(note(openai)).toContain('This project has disabled classifications.');
  await click(openai);
  expect(saveOpenai).toHaveBeenCalledExactlyOnceWith({ workspacePath: project, enabled: false });
  expect(enabled(openai)).toBe('false');
  expect(note(openai)).not.toContain('This project has disabled classifications.');
  expect(saveLegacy).not.toHaveBeenCalled();
});

it('remembers workspace support without applying values from an out-of-order response', async () => {
  await mount();
  let done!: (reply: SettingsOverview) => void;
  getOverview.mockReturnValueOnce(new Promise((resolve) => { done = resolve; }));
  await open();
  await open();
  expect(toggle(openai).disabled).toBe(false);
  await act(async () => done({ ...settings, ...supported, openai_decisions: true, google_decisions: true }));
  expect(enabled(openai)).toBe('false');
  expect(enabled(google)).toBe('false');
  expect(toggle(openai).disabled).toBe(true);
  await click(openai);
  expect(saveLegacy).not.toHaveBeenCalled();
});

it('never retries a legacy endpoint after receiving workspace metadata on a save', async () => {
  await mount();
  saveLegacy.mockResolvedValueOnce({ ...settings, openai_decisions_workspace: null, openai_decisions: true });
  await click(openai);
  expect(enabled(openai)).toBe('false');
  expect(toggle(openai).disabled).toBe(true);
  await click(openai);
  expect(saveLegacy).toHaveBeenCalledTimes(1);
  expect(saveOpenai).not.toHaveBeenCalled();
});

it('rejects failed or mismatched OpenAI replies without changing Google, leaking errors or retrying', async () => {
  settings = { ...settings, ...supported, google_decisions: true };
  const saved = { ...settings, openai_decisions: true, decisions_blocked: true, google_decisions: false };
  await mount();
  const invalid = [
    { ...saved, openai_decisions_workspace: '/other' },
    { ...saved, openai_decisions_workspace: null },
    { ...overview, openai_decisions: true },
    { ...saved, decisions_blocked: undefined },
    { ...saved, openai_decisions: 'yes' },
    settings,
  ];
  saveOpenai.mockRejectedValueOnce(new Error('Private billing account'));
  for (const reply of invalid) saveOpenai.mockResolvedValueOnce(reply);
  for (let i = 0; i <= invalid.length; i++) {
    await click(openai);
    expect(saveOpenai).toHaveBeenCalledTimes(i + 1);
    expect(container.textContent).toContain('Could not save OpenAI classifications.');
    expect(container.textContent).not.toMatch(/Private billing account|\/other/);
    expect(enabled(openai)).toBe('false');
    expect(enabled(google)).toBe('true');
  }
  saveOpenai.mockResolvedValueOnce(saved);
  await click(openai);
  expect(enabled(openai)).toBe('true');
  expect(enabled(google)).toBe('true');
  expect(note(openai)).toContain('This project has disabled classifications.');
  expect(container.textContent).not.toContain('Could not save OpenAI classifications.');
  expect(saveLegacy).not.toHaveBeenCalled();
});

it('discards an older OpenAI veto after refresh and preserves later keyboard focus', async () => {
  settings = { ...settings, ...supported };
  await mount();
  let finish!: (reply: SettingsOverview) => void;
  saveOpenai.mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
  toggle(openai).focus();
  await click(openai);
  expect(toggle(openai).disabled).toBe(true);
  expect(toggle(google).disabled).toBe(true);
  await click(openai);
  await click(google);
  expect(saveOpenai).toHaveBeenCalledExactlyOnceWith({ workspacePath: project, enabled: true });
  expect(saveGoogle).not.toHaveBeenCalled();
  const search = container.querySelector<HTMLInputElement>('#settings-search-input')!;
  search.focus();
  settings = { ...settings, openai_decisions: true, google_decisions: true };
  await open();
  await act(async () => finish({ ...settings, decisions_blocked: true }));
  expect(document.activeElement).toBe(search);
  expect(enabled(openai)).toBe('true');
  expect(enabled(google)).toBe('true');
  expect(note(openai)).not.toContain('This project has disabled classifications.');
  expect(saveLegacy).not.toHaveBeenCalled();
});

it('makes the global opt-in and per-action consequences discoverable before saving', async () => {
  await mount();
  expect(checked()).toBe('false');
  expect(toggle().disabled).toBe(false);
  const description = document.getElementById(toggle().getAttribute('aria-describedby')!)!.textContent;
  for (const phrase of ['across projects', 'desktop chats in the same workspace',
    'confirm each new chat, prompt, steering message or interruption', 'even with Accept all',
    'Chat renames also require your approval', 'review both titles', 'model charges', 'stop running jobs',
    'review each managed worktree list before sharing it with the agent', 'each worktree before creation',
    'keeps your chat open', 'skips hooks and startup scripts', 'Removal stays manual',
    'Moves to managed worktrees require desktop approval', 'confirm each removal of a clean, unused checkout', 'branch and commits stay',
  ]) expect(description).toContain(phrase);
  expect(description).not.toContain('This project has disabled');
  expect(paletteSettings('settings session_control')[0]).toMatchObject({ tab: 'preferences', label: 'Chat handoffs' });
  expect(searchSettings('steer interrupt').flat()[0]?.label).toBe('Chat handoffs');
  expect(paletteSettings('settings rename chat')[0]).toMatchObject({ tab: 'preferences', label: 'Chat handoffs' });
  expect(searchSettings('title changes').flat()[0]?.label).toBe('Chat handoffs');
  for (const term of ['worktree_list', 'worktree_create', 'worktree_remove', 'managed checkout', 'git branch confirmation']) {
    expect(searchSettings(term).flat()).toContainEqual(expect.objectContaining({ tab: 'preferences', label: 'Chat handoffs' }));
  }
  expect(paletteSettings('settings managed worktrees')[0]).toMatchObject({ tab: 'preferences', label: 'Chat handoffs' });
  expect(save).not.toHaveBeenCalled();
});

it('prevents concurrent saves and preserves the prior switch on rejected or mismatched responses', async () => {
  await mount();
  let fail!: (reason: Error) => void;
  save.mockReturnValueOnce(new Promise((_, reject) => { fail = reject; }))
    .mockResolvedValueOnce(overview)
    .mockResolvedValueOnce({ ...overview, session_control: true, session_control_blocked: true, local_artifacts: true })
    .mockResolvedValueOnce(overview);
  await click();
  expect(save).toHaveBeenCalledExactlyOnceWith({ enabled: true });
  expect(checked()).toBe('false');
  for (const label of ['Chat handoffs', 'OpenAI classifications', 'Format on edit', 'Local artifacts']) {
    expect(toggle(label).disabled).toBe(true);
    await click(label);
  }
  expect(save).toHaveBeenCalledTimes(1);
  await act(async () => fail(new Error('private host details')));
  expect(container.textContent).toContain('Could not save chat handoffs.');
  expect(container.textContent).not.toContain('private host details');
  expect(checked()).toBe('false');
  expect(toggle().disabled).toBe(false);
  await click();
  expect(checked()).toBe('false');
  expect(container.textContent).toContain('Could not save chat handoffs.');
  await click();
  expect(checked()).toBe('true');
  expect(toggle('Local artifacts').getAttribute('aria-checked')).toBe('false');
  expect(container.textContent).not.toContain('Could not save chat handoffs.');
  expect(container.textContent).toContain('This project has disabled chat handoffs.');
  await click('OpenAI classifications');
  expect(host.invoke).toHaveBeenCalledWith('set_openai_decisions', { enabled: true });
  expect(toggle('OpenAI classifications').getAttribute('aria-checked')).toBe('true');
  expect(checked()).toBe('true');
  await click();
  expect(save).toHaveBeenLastCalledWith({ enabled: false });
  expect(checked()).toBe('false');
  expect(container.textContent).not.toContain('This project has disabled chat handoffs.');
});

it('refreshes after a concurrent settings reload instead of applying a stale project veto', async () => {
  await mount();
  let finish!: (saved: SettingsOverview) => void;
  save.mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
  await click();
  settings = { ...overview, session_control: true };
  await open();
  await act(async () => finish({ ...settings, session_control_blocked: true }));
  expect(checked()).toBe('true');
  expect(toggle().disabled).toBe(false);
  expect(container.textContent).not.toContain('This project has disabled chat handoffs.');
});

it.each(['legacy', 'partial', 'busy'])('disables chat handoffs while unavailable (%s)', async (condition) => {
  if (condition === 'legacy') delete settings.session_control;
  if (condition !== 'busy') delete settings.session_control_blocked;
  await mount(condition === 'busy' ? {
    sessions: [session(), session({ id: SESSION_ID_2 })],
    running_session_ids: [SESSION_ID_2], running_session_id: SESSION_ID_2,
  } : {});
  expect(toggle().disabled).toBe(true);
  await click();
  expect(save).not.toHaveBeenCalled();
});
