// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { CompactionSettings, SettingsOverview, WorkspaceSnapshot } from '../contract';
import { setFieldValue } from '../lib/fieldEdit';
import { paletteSettings, searchSettings, settingsTarget } from '../lib/settingsSearch';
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
      case 'set_local_feature':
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
      'set_openai_decisions', 'set_session_control', 'set_format_on_edit', 'set_local_artifacts', 'reload_workspace'].includes(name)
  )).toBe(false);
});

it('names both global choices and their limits with searchable, descriptive switches', async () => {
  await mount();
  for (const [label, term, keywords] of [
    [titles, 'anthropic_thinking_titles', 'progress adaptive effort'],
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
  }
  for (const word of ['desktop', 'trusted MCP', 'same server', 'network', 'tools']) expect(note(apps)).toContain(word);
  expect(searchSettings('MCP Apps').flat()[0]?.label).toBe(apps);
  expect(save).not.toHaveBeenCalled();
});

it.each([
  { label: titles, key: 'anthropic_thinking_titles', veto: 'thinking_titles_blocked', sibling: apps },
  { label: apps, key: 'mcp_app_views', veto: 'mcp_app_views_blocked', sibling: titles },
])('saves only $key under its reviewed workspace and honors vetoes', async ({ label, key, veto, sibling }) => {
  await mount();
  let finish!: (saved: SettingsOverview) => void;
  save.mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
  await click(label);
  expect(save).toHaveBeenCalledExactlyOnceWith({
    workspacePath: snapshot().workspace_path, feature: key, enabled: true,
  });
  expect(checked(label)).toBe('false');
  for (const option of [titles, apps, 'Chat handoffs', 'OpenAI classifications', 'Local artifacts', 'Format on edit']) {
    expect(toggle(option).disabled).toBe(true);
    await click(option);
  }
  expect(save).toHaveBeenCalledTimes(1);
  await act(async () => finish({
    ...settings, local_artifacts: true, mcp_app_views: true, anthropic_thinking_titles: true, [veto]: true,
  }));
  expect(checked(label)).toBe('true');
  expect(note(label)).toContain('disabled in this project');
  expect(checked(sibling)).toBe('false');
  expect(checked('Local artifacts')).toBe('false');
  save.mockResolvedValueOnce(settings);
  await click(label);
  expect(save).toHaveBeenLastCalledWith({
    workspacePath: snapshot().workspace_path, feature: key, enabled: false,
  });
  expect(checked(label)).toBe('false');
  expect(note(label)).not.toContain('disabled in this project');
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
    delete settings.mcp_app_views;
  }
  if (state === 'partial') {
    delete settings.mcp_app_views_blocked;
    delete settings.thinking_titles_blocked;
  }
  if (state === 'malformed') {
    settings.thinking_titles_blocked = true;
    settings.mcp_app_views_blocked = true;
  }
  await mount(state === 'background' ? {
    sessions: [session(), session({ id: SESSION_ID_2 })],
    running_session_ids: [SESSION_ID_2], running_session_id: SESSION_ID_2,
  } : { busy: state === 'running' });
  for (const label of [titles, apps]) {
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
    native_available: [], native_active: false, native_ready: false, native_hidden: false,
  } };
}
const card = () => container.querySelector<HTMLElement>('[data-compaction-card]')!;
const modelsPage = () => act(async () => document.getElementById('settings-tab-models')!.click());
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
  Object.assign(settings.compaction!, { native_available: ids, native_ready: true, native_hidden: true });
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
  Object.assign(settings.compaction!, { native_available: ids, native_ready: true, native_active: true });
  save.mockResolvedValueOnce(settings);
  await act(async () => { apply().click(); apply().click(); });
  expect(save).toHaveBeenCalledExactlyOnceWith({ workspacePath: '/work/demo', expected: defaults, settings: next });
  expect(card().querySelector('[data-compaction-preview]')?.textContent).toContain('Native OpenAI compaction');
  expect(apply().disabled).toBe(true);
});

it('keeps existing native choices removable when a credential is missing', async () => {
  settings = summaries({ ...defaults, native_models: ['gpt-6-luna'] }, defaults);
  Object.assign(settings.compaction!, { native_available: ['gpt-6-luna', 'gpt-6.3-astra'] });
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
