// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { AgentEvent, ProviderProfiles, SetupInfo, SetupProvider, WorkspaceSnapshot } from '../contract';
import { resolveSetupDestination } from '../lib/onboarding';
import { loadPreferences, PREFS_STORAGE_KEY } from '../lib/preferences';
import { providerModelLinks, providerProfileGroups } from '../lib/settings';
import { paletteSettings, searchSettings } from '../lib/settingsSearch';
import { model, session, snapshot, userMessage, MESSAGE_ID, SESSION_ID, SESSION_ID_2 } from './fixtures';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const bridge = vi.hoisted(() => ({
  invoke: vi.fn(), setup: vi.fn(), save: vi.fn(),
  event: null as null | ((event: { payload: AgentEvent }) => void),
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: bridge.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, receive: typeof bridge.event) => {
    if (name === 'agent-event') bridge.event = receive;
    return () => {};
  },
}));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));

const project = '/work/demo';
const pdf = '%PDF-1.4\n%%EOF';
function provider(id: string, source: SetupProvider['key_source']): SetupProvider {
  return {
    id, label: 'Shared label', description: 'Local fixture', key_source: source,
    env_var: id + '_KEY', key_required: true, key_placeholder: '', key_url: null, custom: false,
    recommended_model: id + '-model',
    models: [{ id: id + '-model', label: id + ' chat', reasoning: false, context_window: 120000 }],
  };
}
const selected = provider('beta', 'stored');
const info: SetupInfo = {
  workspace_path: project, configured_model: 'alpha-model', preferred_provider: 'alpha',
  providers: [provider('alpha', 'environment'), selected, provider('gamma', 'missing')],
};
const target = { action: selected, workspace: project };
const initialScroll = Element.prototype.scrollIntoView;
let host: HTMLDivElement;
let root: Root;
const node = (selector: string) => host.querySelector<HTMLElement>(selector)!;
const field = (selector = '.composer-input') => host.querySelector<HTMLInputElement | HTMLTextAreaElement>(selector)!;
const action = (id: string) => host.querySelector<HTMLButtonElement>('.settings-provider-row[data-provider="' + id + '"] button')!;
const browse = '[data-setup-start=browse]';
const custom = '[data-setup-start=custom]';
const close = '.onboarding-settings-link';
const open = async () => {
  await act(async () => { window.dispatchEvent(new KeyboardEvent('keydown', { key: ',', ctrlKey: true, cancelable: true })); });
  await act(async () => vi.dynamicImportSettled());
  await click('#settings-tab-providers');
};
async function click(target: string | HTMLElement) {
  await act(async () => (typeof target === 'string' ? node(target) : target).click());
  await act(async () => vi.dynamicImportSettled());
}
async function type(input: HTMLInputElement | HTMLTextAreaElement, value: string) {
  await act(async () => {
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(input), 'value')!.set!.call(input, value);
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
}
async function stage() {
  await type(field(), 'Keep this exact draft.');
  const file = new File([pdf], 'fixture.pdf', { type: 'application/pdf' });
  const event = new Event('paste', { bubbles: true, cancelable: true });
  Object.defineProperty(event, 'clipboardData', { value: { files: [file], types: ['Files'] } });
  await act(async () => { field().dispatchEvent(event); });
  expect(node('.composer-attachment')).toBeTruthy();
}
async function mount(initial: WorkspaceSnapshot = snapshot()) {
  bridge.invoke.mockImplementation(async (command: string, args?: unknown) => {
    switch (command) {
      case 'bootstrap': return initial;
      case 'get_setup_info': return bridge.setup();
      case 'complete_setup': return bridge.save(args);
      case 'get_settings_overview': return {
        permissions: [], mcp_servers: [], custom_commands: [], custom_agents: [], custom_agent_rows: [],
        custom_skill_rows: [], custom_command_notices: [], custom_agent_notices: [], custom_skill_notices: [],
      };
      case 'get_home_overview': return { workspace_path: project, projects: [], sessions: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_projects': case 'list_empty_sessions': case 'pending_questions': case 'pending_secret_requests': return [];
      default: throw Error('Unexpected setup command');
    }
  });
  await act(async () => root.render(createElement(App)));
}

beforeEach(() => {
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  vi.stubGlobal('FileReader', class {
    result = 'data:application/pdf;base64,' + btoa(pdf);
    onload?: () => void;
    readAsDataURL() { queueMicrotask(() => this.onload?.()); }
  });
  Element.prototype.scrollIntoView = vi.fn();
  localStorage.clear();
  host = document.createElement('div');
  document.body.appendChild(host);
  root = createRoot(host);
  bridge.invoke.mockReset();
  bridge.setup.mockReset().mockResolvedValue(info);
  bridge.save.mockReset().mockResolvedValue(snapshot());
  bridge.event = null;
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  Element.prototype.scrollIntoView = initialScroll;
  expect(bridge.invoke.mock.calls.map(([name]) => name)).not.toContain('discover_custom_models');
  expect(bridge.invoke.mock.calls.map(([name]) => name)).not.toContain('send_prompt');
  expect(JSON.stringify(localStorage)).not.toContain(btoa(pdf));
  localStorage.clear();
  vi.unstubAllGlobals();
});

const catalog = () => info.providers.map((row) => model({
  id: row.models[0].id, provider: row.id, release: { name: 'Same name', released: '2025-03-01' },
}));
const countLink = (id: string) => host.querySelector<HTMLButtonElement>('[data-provider-models="' + id + '"]')!;
const searchProviders = 'input[aria-label="Search providers"]';
const searchModels = '#onboarding-model-search';
const group = (id: string) => node('[data-model-provider="' + id + '"]');
const backLink = '.settings-provider-return';

it('carries verified model terms to Manage and returns to the original provider filter, link, focus and draft', async () => {
  await mount(snapshot({ models: catalog() }));
  await stage();
  await open();
  const query = 'BeTa  beta-MODEL Chat';
  await type(field(searchProviders), query);
  expect(action('alpha')).toBeNull();
  expect(action('beta').closest('.settings-provider-row')?.textContent).toContain('Matches beta chat (beta-model)');
  expect(countLink('beta')).toBeTruthy();
  await click(action('beta'));
  expect(field(searchModels).value).toBe('beta-model chat');
  await type(field(searchModels), 'another filter');
  await click(close);
  expect(document.activeElement).toBe(action('beta'));
  expect(field(searchProviders).value).toBe(query);
  expect(action('alpha')).toBeNull();
  await click(countLink('beta'));
  expect(document.activeElement).toBe(group('beta'));
  await click(backLink);
  expect(field(searchProviders).value).toBe(query);
  await click('.settings-back-link');
  expect(field().value).toBe('Keep this exact draft.');
  expect(node('.composer-attachment')).toBeTruthy();
  expect(JSON.stringify([localStorage, sessionStorage])).not.toContain(query);
  expect(bridge.save).not.toHaveBeenCalled();
});

it('finds a nondefault model through its display name and never uses the saved default in its place', async () => {
  const beta = { ...selected, models: [
    ...selected.models, { ...selected.models[0], id: 'special', label: 'École coding' },
  ] };
  bridge.setup.mockResolvedValue({ ...info, providers: [beta], configured_model: 'beta-model' });
  await mount();
  await open();
  await type(field(searchProviders), 'Beta E\u0301cole');
  await click(action('beta'));
  expect(field(searchModels).value).toBe('école');
  expect(node('[data-model=beta-model]')).toBeNull();
  expect(node('[data-model=special]')).toBeTruthy();
  await click('.onboarding-start');
  expect(node('.onboarding-summary-model').textContent).toContain('École coding');
  await click(close);
  expect(field(searchProviders).value).toBe('Beta E\u0301cole');
  expect(bridge.save).not.toHaveBeenCalled();
});

it('requires the same model ID, name and provider after refresh and rejects ambiguous or unbounded search routes', async () => {
  const request = { ...target, search: 'Beta Chat' };
  const item = selected.models[0];
  for (const models of [[], [{ ...item, id: 'replacement' }], [{ ...item, label: 'Beta Chat changed' }], [item, item]]) {
    const stale = { ...info, providers: [{ ...selected, models }] };
    expect(resolveSetupDestination(stale, request)).toBeNull();
  }
  for (const search of ['wrong provider', 'Beta\nChat', 'Beta '.repeat(120)]) {
    expect(resolveSetupDestination(info, { ...target, search })).toBeNull();
  }
  await mount();
  await open();
  await type(field(searchProviders), request.search);
  bridge.setup.mockResolvedValue({ ...info, providers: [{ ...selected, models: [{ ...item, id: 'replacement' }] }] });
  await click(action('beta'));
  expect(node('.onboarding-fallback-error').textContent).toContain('provider details changed');
  expect(field(searchModels)).toBeNull();
  await click(close);
  expect(field(searchProviders).value).toBe('');
  expect(bridge.save).not.toHaveBeenCalled();
});

it('restores a Connect filter without any key draft and never displaces a new query after delayed refresh', async () => {
  await mount();
  await open();
  await type(field(searchProviders), 'gamma-model');
  await click(action('gamma'));
  expect(field(searchModels).value).toBe('gamma-model');
  await type(field('#onboarding-api-key'), 'synthetic-field');
  await click(close);
  expect(field(searchProviders).value).toBe('gamma-model');
  expect(document.activeElement).toBe(action('gamma'));
  await click(action('gamma'));
  expect(field('#onboarding-api-key').value).toBe('');
  let finish!: (value: SetupInfo) => void;
  bridge.setup.mockReturnValueOnce(new Promise<SetupInfo>((resolve) => { finish = resolve; }));
  await click(close);
  const input = field(searchProviders);
  input.focus();
  await type(input, 'beta');
  await act(async () => finish(info));
  expect(document.activeElement).toBe(input);
  expect(input.value).toBe('beta');
  expect(action('gamma')).toBeNull();
  expect(bridge.save).not.toHaveBeenCalled();
});

it('clears search back to its field and moves by keyboard only to visible provider actions', async () => {
  await mount(snapshot({ models: catalog() }));
  await open();
  const input = field(searchProviders);
  const press = (key: string, init?: KeyboardEventInit) => act(async () => {
    input.dispatchEvent(new KeyboardEvent('keydown', { ...init, key, bubbles: true, cancelable: true }));
  });
  await type(input, 'x'.repeat(400));
  expect(node('.settings-projects-empty')?.textContent).not.toContain(input.value);
  await click('.settings-projects-empty button');
  expect(document.activeElement).toBe(input);
  await type(input, 'beta-model');
  await press('ArrowDown', { isComposing: true });
  await press('ArrowDown', { ctrlKey: true });
  expect(document.activeElement).toBe(input);
  await press('ArrowDown');
  expect(document.activeElement).toBe(action('beta'));
  await click('[aria-label="Clear provider search"]');
  expect(document.activeElement).toBe(input);
  await press('ArrowUp');
  expect(document.activeElement).toBe(action('gamma'));
  expect(bridge.save).not.toHaveBeenCalled();
});

it('retires the provider filter with an interrupted setup, even when its old request resolves later', async () => {
  await mount();
  await open();
  await type(field(searchProviders), 'beta-model');
  let finish!: (value: SetupInfo) => void;
  bridge.setup.mockReturnValueOnce(new Promise<SetupInfo>((resolve) => { finish = resolve; }));
  await click(action('beta'));
  await act(async () => bridge.event?.({ payload: {
    type: 'external_prompt', workspace_path: project, session_id: SESSION_ID, message_id: MESSAGE_ID,
    text: 'Independent request',
  } }));
  await act(async () => finish(info));
  expect(host.textContent).toContain('Setup closed');
  expect(field(searchProviders).value).toBe('');
  expect(action('alpha')).toBeTruthy();
  expect(bridge.save).not.toHaveBeenCalled();
});

it('links only connected exact live groups and rejects stale, duplicate and shadowed routes', () => {
  const models = catalog();
  const links = providerModelLinks(info, project, models);
  expect(Array.from(links.entries())).toEqual([['alpha', ['alpha-model']], ['beta', ['beta-model']]]);
  expect(providerModelLinks(null, project, models).size).toBe(0);
  expect(providerModelLinks(info, '/other', models).size).toBe(0);
  expect(providerModelLinks({ ...info, providers: [...info.providers, selected] }, project, models).has('beta')).toBe(false);
  expect(providerModelLinks(info, project, [{ ...models[1], provider: 'other' }, ...models]).has('beta')).toBe(false);
  expect(providerModelLinks(info, project, [{ ...models[1], id: 'different' }]).has('beta')).toBe(false);
  expect(providerModelLinks(info, project, [...models, { ...models[1], id: 'extra' }]).has('beta')).toBe(false);
  expect(providerModelLinks(info, project, models.slice(1)).has('alpha')).toBe(false);
});

it('opens the exact connected group and returns to the filtered provider with keyboard focus and draft intact', async () => {
  await mount(snapshot({ models: catalog() }));
  await stage();
  await open();
  expect(countLink('gamma')).toBeNull();
  expect(countLink('alpha')).toBeTruthy();
  expect(action('beta').getAttribute('aria-label')).toBe('Manage Shared label (beta)');
  await type(field(searchProviders), 'BeTa');
  expect(countLink('alpha')).toBeNull();
  const link = countLink('beta');
  expect(link.getAttribute('aria-label')).toBe('View 1 model for Shared label (beta)');
  const before = bridge.setup.mock.calls.length;
  link.focus();
  await click(link);
  expect(document.activeElement).toBe(group('beta'));
  expect(group('beta').getAttribute('aria-expanded')).toBe('true');
  expect(group('beta').closest('section')?.querySelector('[data-model]')?.getAttribute('data-model')).toBe('beta-model');
  expect(group('alpha')).toBeTruthy();
  expect(node(backLink).closest('section')).toBe(group('beta').closest('section'));
  await type(field('input[aria-label="Search models"]'), 'unmatched');
  expect(group('beta')).toBeNull();
  expect(node(backLink)).toBeTruthy();
  await click(backLink);
  expect(field(searchProviders).value).toBe('BeTa');
  expect(document.activeElement).toBe(countLink('beta'));
  expect(countLink('alpha')).toBeNull();
  expect(bridge.setup).toHaveBeenCalledTimes(before);
  expect(bridge.save).not.toHaveBeenCalled();
  await click('.settings-back-link');
  expect(field().value).toBe('Keep this exact draft.');
  expect(node('.composer-attachment')).toBeTruthy();
  expect(JSON.stringify(localStorage)).not.toContain('BeTa');
});

it('moves retained WebKit panel focus on an explicit count click but respects independent focus', async () => {
  await mount(snapshot({ models: catalog() }));
  await open();
  const panel = node('.settings-tab-panel');
  panel.focus();
  await click(countLink('beta'));
  expect(document.activeElement).toBe(group('beta'));
  panel.focus();
  await click(backLink);
  expect(document.activeElement).toBe(countLink('beta'));
  const tab = node('#settings-tab-providers');
  tab.focus();
  await click(countLink('beta'));
  expect(document.activeElement).toBe(tab);
});

it('retains tab-strip focus on a regular return and clears the visit on unrelated navigation', async () => {
  await mount(snapshot({ models: catalog() }));
  await open();
  await type(field(searchProviders), 'beta');
  await click(countLink('beta'));
  const modelsTab = node('#settings-tab-models');
  modelsTab.focus();
  await act(async () => {
    modelsTab.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowLeft', bubbles: true, cancelable: true }));
  });
  expect(field(searchProviders).value).toBe('beta');
  expect(document.activeElement).toBe(node('#settings-tab-providers'));
  await click(countLink('beta'));
  await click('#settings-tab-preferences');
  await click('#settings-tab-models');
  expect(node(backLink)).toBeNull();
  await click('#settings-tab-providers');
  expect(field(searchProviders).value).toBe('');
});

it('keeps a stale, missing or busy provider from navigating through its count', async () => {
  const models = catalog();
  models[0].provider = 'unrelated';
  await mount(snapshot({ models, busy: true }));
  await open();
  expect(countLink('alpha')).toBeNull();
  expect(countLink('gamma')).toBeNull();
  expect(countLink('beta').disabled).toBe(true);
  await click(countLink('beta'));
  expect(group('beta')).toBeNull();
});

it('rechecks the rendered model IDs at activation and does not follow a changed owner', async () => {
  const models = catalog();
  await mount(snapshot({ models }));
  await open();
  const link = countLink('beta');
  models[1].provider = 'replacement';
  await click(link);
  expect(group('replacement')).toBeNull();
  expect(field(searchProviders)).toBeTruthy();
  expect(bridge.save).not.toHaveBeenCalled();
});

it('does not follow a late setup result or steal focus after moving to Models independently', async () => {
  let reply!: (next: SetupInfo) => void;
  bridge.setup.mockReturnValueOnce(new Promise<SetupInfo>((resolve) => { reply = resolve; }));
  await mount(snapshot({ models: catalog() }));
  await open();
  expect(countLink('beta')).toBeNull();
  await click('#settings-tab-models');
  const input = field('input[aria-label="Search models"]');
  input.focus();
  await type(input, 'alpha');
  await act(async () => reply(info));
  expect(document.activeElement).toBe(input);
  expect(input.value).toBe('alpha');
  expect(group('beta')).toBeNull();
  expect(node(backLink)).toBeNull();
});

it('resolves a unique exact ID and identity against fresh local metadata', () => {
  const fresh = { ...selected, recommended_model: 'new-model' };
  expect(resolveSetupDestination({ ...info, providers: [fresh] }, target)).toBe(fresh);
  for (const providers of [
    [], [info.providers[0]], [selected, fresh], [{ ...selected, custom: true }],
    [{ ...selected, label: 'Updated' }], [{ ...selected, key_source: 'missing' as const }],
    [{ ...selected, env_var: 'OTHER' }], [{ ...selected, key_required: false }],
  ]) expect(resolveSetupDestination({ ...info, providers }, target)).toBeNull();
  expect(resolveSetupDestination({ ...info, workspace_path: '/other' }, target)).toBeNull();
});

it('opens the exact provider and model count from a Windows project with native separators', async () => {
  const workspace = 'C:/Team/App';
  const native = { ...info, workspace_path: 'C:\\Team\\App', workspace_key: workspace };
  bridge.setup.mockResolvedValue(native);
  await mount(snapshot({ models: catalog(), workspace_path: workspace }));
  await open();
  expect(countLink('beta')).toBeTruthy();
  await click(action('beta'));
  expect(document.activeElement).toBe(node('#onboarding-connect-heading'));
  expect(node('.onboarding-model-option.is-selected').textContent).toContain('beta chat');
  expect(bridge.save).not.toHaveBeenCalled();
});

it('does not show another project’s connected providers after a stale refresh', async () => {
  bridge.setup.mockResolvedValue({ ...info, workspace_key: '/other', workspace_path: '/other' });
  await mount(snapshot({ models: catalog() }));
  await open();
  expect(host.textContent).toContain('The workspace changed.');
  expect(countLink('beta')).toBeNull();
  expect(bridge.save).not.toHaveBeenCalled();
});

it('opens the requested provider under duplicate labels, restores its action and preserves the generic picker', async () => {
  await mount();
  await open();
  expect(action('beta').getAttribute('aria-label')).toContain('Manage Shared label (beta)');
  expect(action('beta').closest('.settings-provider-row')?.textContent).toContain('Shared label (beta)');
  await click(action('beta'));
  expect(document.activeElement).toBe(node('#onboarding-connect-heading'));
  expect(node('.onboarding-model-option.is-selected').textContent).toContain('beta chat');
  expect(node('#onboarding-connect-heading').textContent).toContain('Shared label (beta)');
  expect(field('#onboarding-api-key')).toBeNull();
  expect(node('#onboarding-provider-search')).toBeNull();
  await click(close);
  expect(document.activeElement).toBe(action('beta'));
  await click(action('gamma'));
  expect(node('.onboarding-model-option.is-selected').textContent).toContain('gamma chat');
  expect(node('.onboarding-subtitle').textContent).toContain('Paste your API key and pick a model.');
  expect(node('.onboarding-subtitle').textContent).toContain('global default model');
  expect(field('#onboarding-api-key').value).toBe('');
  await click(close);
  expect(document.activeElement).toBe(action('gamma'));
  await click(browse);
  expect(node('#onboarding-provider-search')).not.toBeNull();
  expect(node('.onboarding-subtitle').textContent).toContain('global default model');
  expect(bridge.save).not.toHaveBeenCalled();
});

it('explains the global model preference before confirming an unchanged model in Settings', async () => {
  await mount();
  await open();
  await click(action('alpha'));
  expect(node('.onboarding-subtitle').textContent).toContain('global default model');
  expect(node('.onboarding-subtitle').textContent).toContain('Projects can override it');
  await click('.onboarding-start');
  expect(node('.onboarding-summary-model').textContent).toContain('alpha chat');
  expect(node('#onboarding-default-scope').textContent).toContain('Project settings can override it');
  expect(node('.onboarding-start').getAttribute('aria-describedby')).toBe('onboarding-default-scope');
  await click(close);
  expect(document.activeElement).toBe(action('alpha'));
  expect(bridge.save).not.toHaveBeenCalled();
});

it('opens the custom gateway form without contacting it and restores focus after cancelling', async () => {
  await mount();
  await stage();
  await open();
  await click(custom);
  expect(document.activeElement).toBe(node('#onboarding-custom-heading'));
  expect(field('#onboarding-custom-key').value).toBe('');
  await type(field('#onboarding-custom-url'), 'https://gateway.test/v1');
  await type(field('#onboarding-custom-key'), 'synthetic-field');
  await click(close);
  expect(document.activeElement).toBe(node(custom));
  expect(JSON.stringify(localStorage)).not.toContain('synthetic-field');
  await click('.settings-back-link');
  expect(field().value).toBe('Keep this exact draft.');
  expect(node('.composer-attachment')).not.toBeNull();
});

it('requires review after a provider changes and never falls back to the preferred provider', async () => {
  await mount();
  await open();
  const changed = { ...info, providers: info.providers.filter((item) => item !== selected) };
  bridge.setup.mockResolvedValue(changed);
  await click(action('beta'));
  expect(node('.onboarding-fallback-error').textContent).toContain('provider details changed');
  expect(document.activeElement).toBe(node('.onboarding-fallback-view h2'));
  expect(node('.onboarding-model-option')).toBeNull();
  await click(close);
  expect(document.activeElement).toBe(node(browse));
  expect(bridge.save).not.toHaveBeenCalled();
});

it('offers recovery when a failed save refresh removes the active provider', async () => {
  await mount();
  await open();
  await click(action('beta'));
  await click('.onboarding-start');
  expect(node('.onboarding-summary').textContent).toContain('Shared label (beta)');
  bridge.save.mockRejectedValueOnce(Error('Failed to save.'));
  bridge.setup.mockResolvedValueOnce({ ...info, providers: info.providers.filter((item) => item !== selected) });
  await click('.onboarding-start');
  expect(node('.onboarding-fallback-error').textContent).toContain('Could not verify the selected provider');
  expect(document.activeElement).toBe(node('.onboarding-fallback-view h2'));
  expect(node('.onboarding-loading')).toBeNull();
  await click('.onboarding-fallback .button-primary');
  expect(document.activeElement).toBe(node('#onboarding-connect-heading'));
  expect(node('.onboarding-model-option.is-selected').textContent).toContain('beta chat');
  expect(bridge.save).toHaveBeenCalledOnce();
});

it('discards a pending lookup on cancel and never moves focus after a later keyboard action', async () => {
  await mount();
  await open();
  let launch!: (value: SetupInfo) => void;
  let restore!: (value: SetupInfo) => void;
  bridge.setup.mockReturnValueOnce(new Promise<SetupInfo>((resolve) => { launch = resolve; }))
    .mockReturnValueOnce(new Promise<SetupInfo>((resolve) => { restore = resolve; }));
  await click(action('gamma'));
  expect(node('.onboarding-loading')).not.toBeNull();
  await click(close);
  const query = field('[aria-label="Search providers"]');
  query.focus();
  await type(query, 'alpha');
  await act(async () => launch(info));
  await act(async () => restore(info));
  expect(document.activeElement).toBe(query);
  expect(node('.onboarding-view')).toBeNull();
  expect(query.value).toBe('alpha');
  expect(bridge.save).not.toHaveBeenCalled();
});

it('clears an in-flight route when an external prompt starts work and ignores the late lookup', async () => {
  await mount();
  await open();
  let finish!: (value: SetupInfo) => void;
  bridge.setup.mockReturnValueOnce(new Promise<SetupInfo>((resolve) => { finish = resolve; }));
  await click(action('beta'));
  await act(async () => bridge.event?.({ payload: {
    type: 'external_prompt', workspace_path: project, session_id: SESSION_ID, message_id: MESSAGE_ID,
    text: 'Independent request',
  } }));
  await act(async () => finish(info));
  expect(node('.onboarding-view')).toBeNull();
  expect(host.textContent).toContain('Setup closed');
  expect(action('beta').disabled).toBe(true);
  expect(bridge.save).not.toHaveBeenCalled();
});

it('keeps direct and generic provider changes disabled while another chat is running', async () => {
  await mount(snapshot({ running_session_id: SESSION_ID_2, running_session_ids: [SESSION_ID_2] }));
  await open();
  for (const item of [custom, browse, action('beta')]) {
    const button = typeof item === 'string' ? node(item) as HTMLButtonElement : item;
    expect(button.disabled).toBe(true);
    await click(button);
  }
  expect(node('.onboarding-view')).toBeNull();
  expect(bridge.setup).toHaveBeenCalledTimes(1);
});

it('preserves an explicit message quote on the same owned chat and removes it on a reused ID', async () => {
  const initial = snapshot({ messages: [userMessage(MESSAGE_ID, 'Review this quote.')] });
  await mount(initial);
  await act(async () => {
    node('.turn-bubble').dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true }));
  });
  const quote = [...document.querySelectorAll<HTMLElement>('[role=menuitem]')]
    .find((item) => item.textContent?.includes('Quote message'))!;
  await click(quote);
  expect(node('.composer-quote').textContent).toContain('Review this quote.');
  bridge.save.mockResolvedValueOnce(initial);
  await open();
  await click(action('beta'));
  await click('.onboarding-start');
  await click('.onboarding-start');
  expect(node('.composer-quote').textContent).toContain('Review this quote.');
  const reused = session({ created_at: session().created_at + 42 });
  bridge.save.mockResolvedValueOnce(snapshot({ session: reused, sessions: [reused] }));
  await open();
  await click(action('beta'));
  await click('.onboarding-start');
  await click('.onboarding-start');
  expect(node('.composer-quote')).toBeNull();
});

it.each(['native', 'gateway', 'unsupported'] as const)('keeps same chat media and recomputes %s support after setup', async (pdf) => {
  await mount();
  await stage();
  await open();
  await click(action('beta'));
  const next = model({ id: 'beta-model', provider: 'beta', input_media: { pdf } });
  const active = session({ model_id: next.id });
  bridge.save.mockResolvedValue(snapshot({ model_id: next.id, models: [next], session: active, sessions: [active] }));
  await click('.onboarding-start');
  await click('.onboarding-start');
  expect(bridge.save).toHaveBeenCalledWith(expect.objectContaining({ provider: 'beta', model: 'beta-model', apiKey: null }));
  expect(field().value).toBe('Keep this exact draft.');
  expect(node('.composer-attachment')).toBeTruthy();
  if (pdf === 'unsupported') expect(node('.composer-media-conflict').textContent).toContain('unsupported');
  else expect(node('.composer-media-conflict')).toBeNull();
  if (pdf === 'gateway') expect(node('.composer-media-warning').textContent).toContain('OCR on each request');
  else expect(node('.composer-media-warning')).toBeNull();
});

it.each(['same-empty', 'other-empty', 'reused-id'] as const)('preserves only the exact draft owner on %s', async (kind) => {
  const initial = kind === 'reused-id' ? snapshot() : snapshot({ session: null, sessions: [] });
  const other = session({ created_at: session().created_at + 1 });
  bridge.save.mockResolvedValue(kind === 'reused-id' ? snapshot({ session: other, sessions: [other] })
    : { ...initial, workspace_path: kind === 'same-empty' ? project : '/other' });
  await mount(initial);
  await stage();
  await open();
  await click(action('beta'));
  await click('.onboarding-start');
  await click('.onboarding-start');
  expect(bridge.save).toHaveBeenCalledOnce();
  expect(field().value).toBe(kind === 'same-empty' ? 'Keep this exact draft.' : '');
  expect(Boolean(node('.composer-attachment'))).toBe(kind === 'same-empty');
});

const profiles: ProviderProfiles = {
  revision: '90000000-1000-4000-8000-000000000001',
  workspace_path: project,
  providers: [
    { provider_id: 'alpha', active: 'office', choices: ['office', 'default'], environment_override: true },
    { provider_id: 'beta', active: 'default', choices: ['default', 'Team_B', 'lab.1'], environment_override: false },
  ],
};
const agentReview = {
  revision: '40000000-1000-4000-8000-000000000002',
  workspace_path: project,
  selected: 'build',
  choices: [{ id: 'build', model_id: null }, { id: 'plan', model_id: null }],
};
function switched(id = 'beta', profile = 'Team_B'): ProviderProfiles {
  return {
    ...profiles, revision: '90000000-1000-4000-8000-000000000003',
    providers: profiles.providers.map(group => group.provider_id === id
      ? { ...group, active: profile, choices: [profile, ...group.choices.filter(key => key !== profile)] }
      : group),
  };
}
const profileRow = (id = 'beta') => node('[data-provider="' + id + '"] .settings-provider-profiles');
const account = (id = 'beta') => profileRow(id).querySelector('select')!;
const switchButton = (id = 'beta') => profileRow(id).querySelector('button')!;
const stageProfile = async (choice: string, id = 'beta') => {
  await act(async () => {
    account(id).value = choice;
    account(id).dispatchEvent(new Event('change', { bubbles: true }));
  });
};
async function savedAccounts(data: ProviderProfiles = profiles, initial = snapshot()) {
  await mount(initial);
  const invoke = bridge.invoke.getMockImplementation()!;
  const overview = {
    ...await invoke('get_settings_overview'), config_path: 'config.toml',
    provider_profiles: data, new_chat_agent: agentReview,
  };
  const saved = vi.fn();
  const agent = vi.fn();
  const latest = { overview, initial };
  bridge.invoke.mockImplementation((cmd, args) => {
    if (cmd === 'get_settings_overview') return latest.overview;
    if (cmd === 'switch_provider_profile') return saved(args);
    if (cmd === 'set_default_agent') return agent(args);
    if (cmd === 'bootstrap') return latest.initial;
    return invoke(cmd, args);
  });
  return { saved, agent, latest };
}

it('keeps environment-only providers away from saved profiles and key setup even on a stale account list', async () => {
  const alpha = { ...info.providers[0], env_only: true, env_var: 'TEAM_KEY' };
  const gamma = { ...info.providers[2], env_only: true, env_var: 'unsafe=hidden' };
  bridge.setup.mockResolvedValue({ ...info, providers: [alpha, selected, gamma] });
  const { saved } = await savedAccounts(profiles, snapshot({ models: catalog() }));
  await open();
  expect(profileRow('alpha')).toBeNull();
  expect(action('alpha').title).toContain('Choose a model');
  expect(action('alpha').closest('.settings-provider-row')?.textContent).toContain('Using TEAM_KEY');
  expect(countLink('alpha')).toBeTruthy();
  expect(action('gamma')).toBeNull();
  expect(node('[data-provider="gamma"]').textContent).toContain('Set the configured environment variable and restart');
  expect(host.textContent).not.toContain('unsafe=hidden');
  expect(profileRow()).toBeTruthy();
  await click(action('alpha'));
  expect(node('.onboarding-key-banner').textContent).toContain('Using TEAM_KEY');
  expect(field('#onboarding-api-key')).toBeNull();
  expect(saved).not.toHaveBeenCalled();
  expect(bridge.save).not.toHaveBeenCalled();
});

it('blocks an environment-only ID in the gateway editor and drops any previous typed key', async () => {
  const locked = { ...selected, env_only: true, key_source: 'environment' as const, custom: true, id: 'Team-Key' };
  bridge.setup.mockResolvedValue({ ...info, providers: [locked] });
  await mount();
  await open();
  await click(custom);
  const id = field('#onboarding-custom-id');
  await type(id, 'different');
  await type(field('#onboarding-custom-url'), 'https://gateway.test/v1');
  await type(field('#onboarding-custom-key'), 'synthetic');
  await type(field('#onboarding-custom-models'), 'my-model');
  await type(id, ' Team KEY ');
  expect(id.getAttribute('aria-invalid')).toBe('true');
  expect(node('#onboarding-custom-id-hint').textContent).toContain('Choose a different ID');
  expect(field('#onboarding-custom-key')).toBeNull();
  expect(node('#gateway-hint')).toBeNull();
  expect(node('.onboarding-start').hasAttribute('disabled')).toBe(true);
  await act(async () => { id.form!.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true })); });
  expect(node('.onboarding-summary')).toBeNull();
  await type(id, 'different');
  expect(field('#onboarding-custom-key').value).toBe('');
  await click('.onboarding-start');
  expect(node('.onboarding-summary')).toBeTruthy();
  bridge.setup.mockResolvedValue({ ...info, providers: [locked, { ...locked, id: 'different' }] });
  await click('.onboarding-start');
  expect(node('.onboarding-fallback-error').textContent).toContain('Could not verify');
  expect(bridge.save).not.toHaveBeenCalled();
  expect(bridge.invoke.mock.calls.map(([name]) => name)).not.toContain('discover_custom_models');
});

it('switches only the reviewed provider account, preserving Plan, the draft and attachments', async () => {
  const current = session({ mode: 'plan' });
  const { saved, latest } = await savedAccounts(profiles, snapshot({
    mode: 'plan', session: current, sessions: [current], models: catalog(),
  }));
  await stage();
  await open();
  expect(searchSettings('switch saved account').flat()[0]?.tab).toBe('providers');
  expect(paletteSettings('settings provider profiles')[0]?.tab).toBe('providers');
  expect(account().getAttribute('aria-label')).toContain('Shared label (beta)');
  expect(account().value).toBe('default');
  expect(switchButton().disabled).toBe(true);
  expect(profileRow().textContent).toContain('across projects');
  expect(profileRow('gamma')).toBeNull();
  await stageProfile('Team_B');
  expect(saved).not.toHaveBeenCalled();
  let finish!: (value: unknown) => void;
  saved.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  switchButton().focus();
  await click(switchButton());
  await click(switchButton());
  expect(saved).toHaveBeenCalledExactlyOnceWith({ request: {
    workspace_path: project, revision: profiles.revision, provider_id: 'beta', profile: 'Team_B',
  } });
  expect(switchButton().getAttribute('aria-busy')).toBe('true');
  expect(account().disabled && account('alpha').disabled && action('alpha').disabled).toBe(true);
  expect(node(browse).hasAttribute('disabled')).toBe(true);
  switchButton().blur();
  await act(async () => finish({ ...latest.overview, provider_profiles: switched() }));
  expect(document.activeElement).toBe(account());
  expect(account().selectedOptions[0].text).toBe('Team_B (current)');
  expect(switchButton().disabled).toBe(true);
  expect(JSON.stringify(localStorage)).not.toContain('Team_B');
  await click('.settings-back-link');
  expect(field().value).toBe('Keep this exact draft.');
  expect(node('.composer-attachment')).toBeTruthy();
  expect(node('.composer-readonly-note').getAttribute('aria-label')).toBe('Plan · Read-only');
  expect(bridge.invoke.mock.calls.map(([cmd]) => cmd).filter(cmd =>
    ['set_agent', 'set_model', 'reload_workspace', 'load_session', 'new_session', 'complete_setup'].includes(cmd),
  )).toEqual([]);
});

it('keeps an environment override explicit and provider search focused on Manage', async () => {
  const { saved, latest } = await savedAccounts();
  await open();
  expect(profileRow('alpha').textContent).toContain('environment key takes precedence');
  await type(field(searchProviders), 'alpha');
  await stageProfile('default', 'alpha');
  await act(async () => {
    field(searchProviders).dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowUp', bubbles: true, cancelable: true }));
  });
  expect(document.activeElement).toBe(action('alpha'));
  expect(saved).not.toHaveBeenCalled();
  saved.mockResolvedValueOnce({ ...latest.overview, provider_profiles: switched('alpha', 'default') });
  await click(switchButton('alpha'));
  expect(saved).toHaveBeenCalledExactlyOnceWith({ request: {
    workspace_path: project, revision: profiles.revision, provider_id: 'alpha', profile: 'default',
  } });
  expect(account('alpha').selectedOptions[0].text).toBe('default (current)');
  expect(profileRow('alpha').textContent).toContain('environment key takes precedence');
  expect(field(searchProviders).value).toBe('alpha');
});

it('matches saved accounts against the entire exact connected catalog before search', () => {
  const beta = profiles.providers[1];
  expect([...providerProfileGroups(profiles, info, project).keys()]).toEqual(['alpha', 'beta']);
  for (const review of [
    undefined,
    { ...profiles, workspace_path: '/elsewhere' },
    { ...profiles, revision: 'invalid' },
    { ...profiles, revision: profiles.revision.replace('-4000-', '-3000-') },
    { ...profiles, providers: Array.from({ length: 4097 }, () => beta) },
  ]) expect(providerProfileGroups(review, info, project).size).toBe(0);
  expect(providerProfileGroups(profiles, { ...info, workspace_path: '/elsewhere' }, project).size).toBe(0);
  for (const twin of ['Beta', 'beta', ' beta ']) {
    const catalog = { ...info, providers: [...info.providers, provider(twin, 'missing')] };
    const review = { ...profiles, providers: [...profiles.providers, { ...beta, provider_id: twin }] };
    expect([...providerProfileGroups(profiles, catalog, project).keys()]).toEqual(['alpha']);
    expect([...providerProfileGroups(review, info, project).keys()]).toEqual(['alpha']);
  }
  for (const change of [
    { active: 'Team_B' }, { active: 'missing' }, { choices: ['default'] },
    { choices: ['default', 'Default'] }, { choices: ['default', 'nested/path'] },
    { choices: ['default', 'a'.repeat(65)] }, { choices: ['default', 'api_key'] },
    { choices: ['default', 'sk-private'] }, { choices: ['default', ' work'] },
    { choices: ['default', ...Array.from({ length: 4096 }, (_, index) => String(index))] },
    { provider_id: 'Beta' }, { provider_id: 'gamma' }, { environment_override: true },
  ]) {
    const review = { ...profiles, providers: [{ ...beta, ...change }] };
    expect(providerProfileGroups(review, info, project).size).toBe(0);
  }
});

it('omits the saved account selector for ordinary single-account, disconnected and conflicting rows', async () => {
  const { saved } = await savedAccounts({ ...profiles, providers: [
    { ...profiles.providers[0], choices: ['office'] },
    { ...profiles.providers[1], choices: ['default', 'sk-private'] },
    { ...profiles.providers[1], provider_id: 'gamma' },
  ] });
  await open();
  expect(node('.settings-provider-profiles')).toBeNull();
  expect(host.textContent).not.toContain('sk-private');
  expect(action('beta').disabled).toBe(false);
  expect(action('gamma').disabled).toBe(false);
  expect(saved).not.toHaveBeenCalled();
});

it.each(['running', 'background'])('keeps account controls disabled during %s work', async state => {
  const { saved } = await savedAccounts(profiles, snapshot(state === 'running'
    ? { busy: true } : { running_session_ids: [SESSION_ID_2] }));
  await open();
  expect(host.textContent).toContain('running chats');
  expect(account().disabled).toBe(true);
  await stageProfile('Team_B');
  await click(switchButton());
  expect(saved).not.toHaveBeenCalled();
});

it.each(['wrong project', 'config changed', 'wrong choice', 'old revision', 'changed options', 'conflict',
  'unknown error', 'already switched'])('refreshes saved accounts deliberately after %s', async reason => {
  const { saved, latest } = await savedAccounts();
  await open();
  await stageProfile('Team_B');
  const next = switched();
  if (reason === 'conflict') saved.mockRejectedValueOnce(
    'The saved account changed during the switch. Refresh Settings before trying again.');
  else if (reason === 'unknown error') saved.mockRejectedValueOnce('private-path-invalid');
  else if (reason === 'already switched') saved.mockRejectedValueOnce(
    'The account switched. Refresh Settings to see the current selection.');
  else saved.mockResolvedValueOnce({
    ...latest.overview, ...(reason === 'config changed' && { config_path: '/private-path-invalid' }),
    provider_profiles: {
      ...next, ...(reason === 'old revision' && { revision: profiles.revision }),
      ...(reason === 'wrong project' && { workspace_path: '/private-path-invalid' }),
      ...(reason === 'wrong choice' && { providers: switched('beta', 'lab.1').providers }),
      ...(reason === 'changed options' && { providers: [{ ...next.providers[1], choices: ['Team_B', 'default'] }] }),
    },
  });
  await click(switchButton());
  expect(account().disabled).toBe(true);
  expect(switchButton().textContent).toBe('Refresh');
  expect(profileRow().querySelector('[role="alert"]')?.textContent).toContain('Refresh Settings');
  expect(host.innerHTML).not.toContain('private-path-invalid');
  expect(host.textContent).not.toContain('Saved account changed for this provider.');
  const revision = '90000000-1000-4000-8000-000000000004';
  latest.overview = { ...latest.overview, provider_profiles: { ...profiles, revision } };
  await click(switchButton());
  expect(saved).toHaveBeenCalledTimes(1);
  expect(account().value).toBe('default');
  expect(switchButton().disabled).toBe(true);
  expect(profileRow().querySelector('[role="alert"]')).toBeNull();
  await stageProfile('lab.1');
  saved.mockResolvedValueOnce({ ...latest.overview, provider_profiles: switched('beta', 'lab.1') });
  await click(switchButton());
  expect(saved).toHaveBeenLastCalledWith({ request: {
    workspace_path: project, revision, provider_id: 'beta', profile: 'lab.1',
  } });
  expect(account().selectedOptions[0].text).toBe('lab.1 (current)');
});

it('retains the deliberate account choice after a rolled back failure for explicit retry', async () => {
  const { saved, latest } = await savedAccounts();
  await open();
  await stageProfile('Team_B');
  saved.mockRejectedValueOnce('The previous account is still selected. Check the provider and try again.');
  await click(switchButton());
  expect(profileRow().querySelector('[role="alert"]')?.textContent).toContain('previous account');
  expect(account().value).toBe('Team_B');
  expect(account().options[0].text).toBe('default (current)');
  expect(switchButton().disabled).toBe(false);
  expect(saved).toHaveBeenCalledTimes(1);
  saved.mockResolvedValueOnce({ ...latest.overview, provider_profiles: switched() });
  await click(switchButton());
  expect(saved).toHaveBeenCalledTimes(2);
  expect(switchButton().disabled).toBe(true);
  expect(profileRow().querySelector('[role="alert"]')).toBeNull();
});

it.each(['workspace', 'review'])('retires a late account switch when a new %s takes over', async owner => {
  const { saved, latest } = await savedAccounts();
  await open();
  await stageProfile('Team_B');
  let resolve!: (overview: unknown) => void;
  saved.mockReturnValueOnce(new Promise(finish => { resolve = finish; }));
  const response = { ...latest.overview, provider_profiles: switched() };
  await click(switchButton());
  const workspace_path = owner === 'workspace' ? '/work/other' : project;
  const next = { ...switched('beta', 'lab.1'), workspace_path };
  latest.overview = { ...latest.overview, provider_profiles: next };
  if (owner === 'workspace') {
    latest.initial = snapshot({ workspace_path, session: null });
    bridge.setup.mockResolvedValue({ ...info, workspace_path });
    const clock = vi.spyOn(Date, 'now').mockReturnValue(Date.now() + 2000);
    try {
      await act(async () => { window.dispatchEvent(new Event('focus')); });
    } finally { clock.mockRestore(); }
  } else {
    await click('#settings-tab-agents');
    expect(node('[role="tabpanel"]').hasAttribute('inert')).toBe(true);
    expect(node('#new-chat-agent').hasAttribute('disabled')).toBe(true);
    // Returning to Preferences refreshes the native overview, including
    // changes from the independent Secrets panel.
    await click('#settings-tab-preferences');
    await click('#settings-tab-providers');
  }
  const search = field(searchProviders);
  act(() => search.focus());
  await act(async () => resolve(response));
  expect(document.activeElement).toBe(search);
  expect(account().value).toBe('lab.1');
  expect(account().disabled).toBe(false);
  expect(switchButton().disabled).toBe(true);
  expect(host.textContent).not.toContain('Saved account changed for this provider.');
  expect(profileRow().querySelector('[role="alert"]')).toBeNull();
  expect(saved).toHaveBeenCalledTimes(1);
});

it('replaces both account and default agent reviews after each change', async () => {
  const { saved, agent, latest } = await savedAccounts();
  await open();
  await stageProfile('Team_B');
  const revision = '60000000-0000-4000-8000-000000000005';
  const next = { ...latest.overview, new_chat_agent: { ...agentReview, revision }, provider_profiles: switched() };
  saved.mockResolvedValueOnce(next);
  await click(switchButton());
  await click('#settings-tab-agents');
  const choose = node('#new-chat-agent') as HTMLSelectElement;
  await act(async () => {
    choose.value = 'plan';
    choose.dispatchEvent(new Event('change', { bubbles: true }));
  });
  const profileRevision = '70000000-0000-4000-8000-000000000006';
  const rotated = {
    ...next, provider_profiles: { ...next.provider_profiles, revision: profileRevision },
    new_chat_agent: { ...agentReview, selected: 'plan' },
  };
  agent.mockResolvedValueOnce(rotated);
  await click('[data-default-agent] button');
  expect(agent).toHaveBeenCalledExactlyOnceWith({ request: { workspace_path: project, revision, agent: 'plan' } });
  await click('#settings-tab-providers');
  expect(account().value).toBe('Team_B');
  await stageProfile('default');
  saved.mockResolvedValueOnce({ ...rotated, new_chat_agent: undefined, provider_profiles: profiles });
  await click(switchButton());
  expect(saved).toHaveBeenLastCalledWith({ request: {
    workspace_path: project, revision: profileRevision, provider_id: 'beta', profile: 'default',
  } });
  await click('#settings-tab-agents');
  expect(node('#new-chat-agent')).toBeNull();
});

it('drops any staged account choice when another provider rotates the shared review', async () => {
  const { saved, latest } = await savedAccounts();
  await open();
  await stageProfile('default', 'alpha');
  await stageProfile('Team_B');
  expect(switchButton('alpha').disabled).toBe(false);
  saved.mockResolvedValueOnce({ ...latest.overview, provider_profiles: switched() });
  await click(switchButton());
  expect(account('alpha').value).toBe('office');
  expect(switchButton('alpha').disabled).toBe(true);
  expect(saved).toHaveBeenCalledTimes(1);
});

const publicGateway = { ...provider('openrouter', 'stored'), public_models: true };
const publicSetup: SetupInfo = {
  workspace_path: project, providers: [publicGateway], preferred_provider: publicGateway.id,
  configured_model: publicGateway.recommended_model,
};
const priorRoute = model({ id: publicGateway.recommended_model, provider: publicGateway.id, context_window: 120000 });
const candidate = {
  id: 'org/model', localId: 'openrouter/org/model', upstream: null, contextWindow: 32000, maxInput: 30000,
  maxOutput: 2048, tools: true, reasoning: false, efforts: null, vision: null, pdf: null,
  inputCostPerMtok: null, outputCostPerMtok: null,
};
const preview = {
  review_id: '00000000-1234-1234-1234-1234567890ab', provider: publicGateway.id, models: [candidate], omitted: 0,
};
const noMedia = { images: [], pdf: 'unsupported' as const };
const refreshed = {
  added_model_id: candidate.localId,
  models: [priorRoute, model({
    id: candidate.localId, provider: publicGateway.id, context_window: 32000, max_input: 30000, max_output: 2048,
    supports_tools: true, supports_thinking: false, input_media: noMedia, pricing_unknown: true,
    reasoning_variants: [{ id: 'default', label: 'Default' }],
    input_cost_per_mtok: 0, output_cost_per_mtok: 0,
  })],
  setup: { ...publicSetup, providers: [{ ...publicGateway, models: [...publicGateway.models, {
    id: candidate.localId, label: 'Chat', supports_tools: true, input_media: noMedia, reasoning: false, context_window: 32000, max_input: 30000,
  }] }] },
};
const findPublic = '.settings-provider-models button';
const publicRadio = '.provider-candidate-list input';
const confirmPublic = '.provider-candidate-review button';
const gatewayCalls = () => bridge.invoke.mock.calls.filter(([name]) => /_provider_models?$/.test(name));

async function openGateway({
  lookup = async (): Promise<unknown> => preview,
  add = async (): Promise<unknown> => refreshed,
  native = true, busy = false,
} = {}) {
  const chat = session({ model_id: priorRoute.id });
  bridge.setup.mockResolvedValue(publicSetup);
  await mount(snapshot({ model_id: priorRoute.id, session: chat, sessions: [chat], models: [priorRoute], busy }));
  const invoke = bridge.invoke.getMockImplementation()!;
  bridge.invoke.mockImplementation(async (name, args) => {
    if (name === 'preview_provider_models') return lookup();
    if (name === 'add_provider_model') return add();
    if (name !== 'cancel_provider_models') return invoke(name, args);
  });
  if (!busy) await stage();
  if (native) vi.stubGlobal('__TAURI_INTERNALS__', {});
  await open();
}

it('adds exactly one reviewed remote ID and refreshes both lists while preserving the current route, draft and PDF', async () => {
  await openGateway();
  expect(node(findPublic).textContent).toContain('Find models');
  expect(gatewayCalls()).toHaveLength(0);
  await click(findPublic);
  const target = { workspace: project, model: priorRoute.id, session_id: SESSION_ID, agent: 'build' };
  const lookup = ['preview_provider_models', { provider: publicGateway.id, target }];
  expect(gatewayCalls()).toEqual([lookup]);
  await click(publicRadio);
  expect(node('.provider-candidate-review').textContent).toContain(candidate.localId);
  const button = node(confirmPublic);
  await act(async () => { button.click(); button.click(); });
  expect(gatewayCalls()).toEqual([lookup, ['add_provider_model', { reviewId: preview.review_id, modelId: candidate.id }]]);
  expect(node('.settings-provider-models').textContent).toContain('Added ' + candidate.localId);
  expect(countLink(publicGateway.id).textContent).toContain('2');
  await click(countLink(publicGateway.id));
  expect(group(publicGateway.id).closest('section')!.querySelector('[data-model="' + candidate.localId + '"]')).toBeTruthy();
  expect(group(publicGateway.id).closest('section')!.querySelector('[data-model="' + priorRoute.id + '"]')).toBeTruthy();
  await click(backLink);
  await click('.settings-back-link');
  expect(field().value).toBe('Keep this exact draft.');
  expect(node('.composer-attachment')).toBeTruthy();
  expect(bridge.save).not.toHaveBeenCalled();
  expect(bridge.invoke.mock.calls.map(([name]) => name)).not.toContain('set_model');
  expect(JSON.stringify([localStorage, sessionStorage])).not.toContain(preview.review_id);
});

it('drops a lookup across an intervening settings tab and revokes the exact late review', async () => {
  let done!: (value: unknown) => void;
  await openGateway({ lookup: () => new Promise(resolve => { done = resolve; }) });
  await click(findPublic);
  await click('#settings-tab-models');
  await click('#settings-tab-providers');
  await act(async () => done(preview));
  expect(gatewayCalls().map(([name]) => name)).toEqual(['preview_provider_models', 'cancel_provider_models']);
  expect(gatewayCalls().at(-1)?.[1]).toEqual({ reviewId: preview.review_id });
  expect(node(publicRadio)).toBeNull();
  expect(countLink(publicGateway.id).textContent).toContain('1');
});

it('never installs an unexpected changed default and releases the write lock after the failed refresh', async () => {
  let finish!: (next: unknown) => void;
  await openGateway({ add: () => new Promise(resolve => { finish = resolve; }) });
  await click(findPublic);
  await click(publicRadio);
  await click(confirmPublic);
  expect(field(findPublic).disabled).toBe(true);
  expect(node(confirmPublic)).toBeNull();
  await act(async () => finish({ ...refreshed, setup: { ...refreshed.setup, configured_model: candidate.localId } }));
  expect(field(findPublic).disabled).toBe(false);
  expect(node('.settings-provider-models').textContent).toContain('Could not verify the updated catalog');
  expect(countLink(publicGateway.id).textContent).toContain('1');
  expect(gatewayCalls().map(([name]) => name)).toEqual(['preview_provider_models', 'add_provider_model']);
});

it('keeps public catalog commands unavailable in browser-only Settings and during a live turn', async () => {
  await openGateway({ native: false, busy: true });
  expect(node(findPublic)).toBeNull();
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  await click('#settings-tab-models');
  await click('#settings-tab-providers');
  expect(field(findPublic).disabled).toBe(true);
  await click(findPublic);
  expect(gatewayCalls()).toEqual([]);
});

it('keeps provider search on Manage and includes review and Add in the connected row keyboard order', async () => {
  await openGateway();
  const press = (key: string, init?: KeyboardEventInit) => {
    const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...init });
    act(() => { document.activeElement!.dispatchEvent(event); });
    return event.defaultPrevented;
  };
  act(() => { field(searchProviders).focus(); });
  press('ArrowUp');
  expect(document.activeElement).toBe(action(publicGateway.id));
  expect(press('Tab', { isComposing: true })).toBe(false);
  expect(press('Tab', { keyCode: 229 })).toBe(false);
  expect(press('Tab')).toBe(true);
  expect(document.activeElement).toBe(countLink(publicGateway.id));
  press('Tab');
  expect(document.activeElement).toBe(node(findPublic));
  await click(findPublic);
  press('Tab');
  expect(document.activeElement).toBe(node('[aria-label="Filter public models"]'));
  press('ArrowDown');
  press('Enter');
  expect(document.activeElement).toBe(node(publicRadio));
  press('Tab');
  expect(document.activeElement).toBe(node(confirmPublic));
  expect(press('Tab')).toBe(false);
  press('Tab', { shiftKey: true });
  expect(document.activeElement).toBe(node(publicRadio));
  press('Escape');
  expect(document.activeElement).toBe(node(findPublic));
  expect(gatewayCalls().map(([name]) => name)).toEqual(['preview_provider_models', 'cancel_provider_models']);
  // The row yields Ctrl+Tab unchanged to the app's existing global shortcut.
  let rowPrevented: boolean | undefined;
  host.addEventListener('keydown', event => { rowPrevented = event.defaultPrevented; }, { once: true });
  await act(async () => { expect(press('Tab', { ctrlKey: true })).toBe(true); });
  expect(rowPrevented).toBe(false);
});

it('guards provider filters and section switches only for the confirmed write and unlocks on rejection', async () => {
  let fail!: (reason: unknown) => void;
  await openGateway({ add: () => new Promise((_, reject) => { fail = reject; }) });
  await type(field(searchProviders), publicGateway.id);
  await click(findPublic);
  expect(field(searchProviders).disabled).toBe(false);
  expect(field('#settings-tab-models').disabled).toBe(false);
  await click(publicRadio);
  await click(confirmPublic);
  expect(field(searchProviders).disabled).toBe(true);
  expect(field('[aria-label="Clear provider search"]').disabled).toBe(true);
  expect(field('#settings-tab-models').disabled).toBe(true);
  await click('#settings-tab-models');
  expect(node('#settings-tab-providers').getAttribute('aria-selected')).toBe('true');
  await act(async () => fail(Error('do not show this reason')));
  expect(host.textContent).not.toContain('do not show this reason');
  expect(node('.settings-provider-models').textContent).toContain('Could not add');
  expect(field(searchProviders).disabled).toBe(false);
  expect(field(searchProviders).value).toBe(publicGateway.id);
  expect(field('[aria-label="Clear provider search"]').disabled).toBe(false);
  expect(field('#settings-tab-models').disabled).toBe(false);
  await click('#settings-tab-models');
  expect(node('#settings-tab-models').getAttribute('aria-selected')).toBe('true');
  expect(gatewayCalls().map(([name]) => name)).toEqual(['preview_provider_models', 'add_provider_model']);
});

it('does not publish a late successful write into a later settings visit', async () => {
  let finish!: (value: unknown) => void;
  await openGateway({ add: () => new Promise(resolve => { finish = resolve; }) });
  await click(findPublic);
  await click(publicRadio);
  await click(confirmPublic);
  await click('.settings-back-link');
  expect(field().value).toBe('Keep this exact draft.');
  await act(async () => finish(refreshed));
  expect(host.textContent).not.toContain('Added ' + candidate.localId);
  await open();
  expect(node('.settings-provider-models').textContent).not.toContain(candidate.localId);
  expect(countLink(publicGateway.id).textContent).toContain('1');
  expect(gatewayCalls().map(([name]) => name)).toEqual(['preview_provider_models', 'add_provider_model']);
});

async function pickerShortcut() {
  const event = new KeyboardEvent('keydown', { key: "'", code: 'Quote', ctrlKey: true, bubbles: true, cancelable: true });
  await act(async () => { (document.activeElement ?? window).dispatchEvent(event); });
  await act(async () => vi.dynamicImportSettled());
  return event.defaultPrevented;
}
const pickerInput = '.model-picker-search-input';
const newChoice = '[data-model-id="' + candidate.localId + '"]';
const listReads = () => bridge.invoke.mock.calls.filter(([name]) => name === 'list_models').length;
async function pendingAddition() {
  let finish!: (value: unknown) => void;
  let reject!: (error: unknown) => void;
  await openGateway({ add: () => new Promise((resolve, fail) => { finish = resolve; reject = fail; }) });
  const invoke = bridge.invoke.getMockImplementation()!;
  const list = vi.fn().mockResolvedValue(refreshed.models);
  bridge.invoke.mockImplementation(async (name, args) => name === 'list_models' ? list() : invoke(name, args));
  await click(findPublic);
  await click(publicRadio);
  await click(confirmPublic);
  expect(node(findPublic).textContent).toContain('Adding');
  return { finish, reject, list };
}

it('keeps a saving provider visible on the picker shortcut and permits a fresh shortcut once both lists arrive', async () => {
  const { finish } = await pendingAddition();
  const prior = bridge.setup.mock.calls.length;
  expect(await pickerShortcut()).toBe(true);
  expect(node(pickerInput)).toBeNull();
  expect(node(findPublic).textContent).toContain('Adding');
  await act(async () => finish(refreshed));
  expect(node('.settings-provider-models').textContent).toContain('Added ' + candidate.localId);
  expect(listReads()).toBe(0);
  expect(bridge.setup).toHaveBeenCalledTimes(prior);
  expect(node(pickerInput)).toBeNull();
  expect(await pickerShortcut()).toBe(true);
  expect(node(pickerInput)).toBeTruthy();
  await type(field(pickerInput), candidate.localId);
  expect(node(newChoice)).toBeTruthy();
  expect(field().value).toBe('Keep this exact draft.');
  expect(node('.composer-attachment')).toBeTruthy();
  expect(bridge.invoke.mock.calls.map(([name]) => name)).not.toContain('set_model');
});

it('allows the picker during a review and releases it after a rejected write without any recovery reads', async () => {
  const { reject } = await pendingAddition();
  expect(await pickerShortcut()).toBe(true);
  expect(node(pickerInput)).toBeNull();
  await act(async () => reject(Error('private failure')));
  expect(node('.settings-provider-models').textContent).toContain('Could not add');
  await click(findPublic);
  expect(node(publicRadio)).toBeTruthy();
  expect(await pickerShortcut()).toBe(true);
  expect(node(pickerInput)).toBeTruthy();
  expect(node(newChoice)).toBeNull();
  expect(gatewayCalls().map(([name]) => name)).toEqual([
    'preview_provider_models', 'add_provider_model', 'preview_provider_models', 'cancel_provider_models',
  ]);
  expect(listReads()).toBe(0);
});

it.each(['Back', 'Home'])('rechecks both lists after Add and %s and preserves the departed view and draft', async exit => {
  const { finish, list } = await pendingAddition();
  const prior = bridge.setup.mock.calls.length;
  await click(exit === 'Home' ? '.sidebar-brand' : '.settings-back-link');
  expect(node(findPublic)).toBeNull();
  if (exit === 'Back') expect(field().value).toBe('Keep this exact draft.');
  bridge.setup.mockResolvedValue(refreshed.setup);
  await act(async () => finish(refreshed));
  expect(list).toHaveBeenCalledTimes(1);
  expect(bridge.setup).toHaveBeenCalledTimes(prior + 1);
  expect(node(findPublic)).toBeNull();
  expect(node(pickerInput)).toBeNull();
  expect(host.textContent).not.toContain('Added ' + candidate.localId);
  if (exit === 'Home') expect(node('.nav-item[aria-current="page"]').textContent).toContain('Home');
  expect(await pickerShortcut()).toBe(true);
  await type(field(pickerInput), candidate.localId);
  expect(node(newChoice)).toBeTruthy();
  expect(field().value).toBe('Keep this exact draft.');
  expect(node('.composer-attachment')).toBeTruthy();
  expect(bridge.invoke.mock.calls.map(([name]) => name)).not.toContain('set_model');
});

it.each(['setup', 'models', 'failure'])('refuses a departed catalog on fresh %s mismatch and releases the picker', async kind => {
  const { finish, list } = await pendingAddition();
  await click('.settings-back-link');
  bridge.setup.mockResolvedValue(kind === 'setup' ? publicSetup : refreshed.setup);
  if (kind === 'models') list.mockResolvedValue([priorRoute]);
  if (kind === 'failure') list.mockRejectedValue(Error('private failure'));
  await act(async () => finish(refreshed));
  expect(list).toHaveBeenCalledTimes(1);
  expect(node(findPublic)).toBeNull();
  expect(host.textContent).not.toContain('private failure');
  expect(await pickerShortcut()).toBe(true);
  expect(node(pickerInput)).toBeTruthy();
  expect(node(newChoice)).toBeNull();
});

it('never installs a pending metadata pair across a second navigation or steals focus', async () => {
  const { finish, list } = await pendingAddition();
  await click('.settings-back-link');
  bridge.setup.mockResolvedValue(refreshed.setup);
  let reply!: (value: unknown) => void;
  list.mockReturnValue(new Promise(resolve => { reply = resolve; }));
  await act(async () => finish(refreshed));
  expect(list).toHaveBeenCalledTimes(1);
  expect(await pickerShortcut()).toBe(true);
  expect(node(pickerInput)).toBeNull();
  await click('.sidebar-brand');
  const focused = document.activeElement;
  await act(async () => reply(refreshed.models));
  expect(document.activeElement).toBe(focused);
  expect(host.textContent).not.toContain('Added ' + candidate.localId);
  expect(await pickerShortcut()).toBe(true);
  expect(node(newChoice)).toBeNull();
});

it('does not start a departed recovery after an intervening turn', async () => {
  const { finish, list } = await pendingAddition();
  const before = bridge.setup.mock.calls.length;
  await click('.settings-back-link');
  await act(async () => bridge.event?.({ payload: {
    type: 'external_prompt', workspace_path: project, session_id: SESSION_ID, message_id: MESSAGE_ID,
    text: 'Independent request',
  } }));
  await act(async () => finish(refreshed));
  expect(list).not.toHaveBeenCalled();
  expect(bridge.setup).toHaveBeenCalledTimes(before);
  expect(host.textContent).not.toContain('Added ' + candidate.localId);
  expect(node(pickerInput)).toBeNull();
});

it('discards fresh matching metadata if Settings is reopened before the second read completes', async () => {
  const { finish, list } = await pendingAddition();
  await click('.settings-back-link');
  let reply!: (next: unknown) => void;
  bridge.setup.mockReturnValueOnce(new Promise(resolve => { reply = resolve; }));
  await act(async () => finish(refreshed));
  expect(list).toHaveBeenCalledTimes(1);
  await act(async () => { window.dispatchEvent(new KeyboardEvent('keydown', { key: ',', ctrlKey: true, cancelable: true })); });
  await act(async () => vi.dynamicImportSettled());
  expect(node('#settings-tab-preferences').getAttribute('aria-selected')).toBe('true');
  await act(async () => reply(refreshed.setup));
  await click('#settings-tab-providers');
  expect(countLink(publicGateway.id).textContent).toContain('1');
  expect(host.textContent).not.toContain('Added ' + candidate.localId);
  expect(node(pickerInput)).toBeNull();
  expect(await pickerShortcut()).toBe(true);
  expect(node(newChoice)).toBeNull();
});

const followAdded = '.settings-provider-models [role=status] + button';
const modelsSearch = 'input[aria-label="Search models"]';
const hiddenChoice = '[data-model="' + candidate.localId + '"] [role=switch]';
async function addFromFilteredProvider(hidden = false) {
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
    hiddenModels: hidden ? [candidate.localId] : [],
    favouriteModels: [candidate.localId],
  }));
  await openGateway();
  await type(field(searchProviders), 'OpenROUTER');
  await click(findPublic);
  await click(publicRadio);
  expect(node(followAdded)).toBeNull();
  await click(confirmPublic);
  expect(node(pickerInput)).toBeNull();
  expect(countLink(publicGateway.id).textContent).toContain('2');
}

it('opens the exact added favourite in the provider picker only on request and leaves the current model and draft alone', async () => {
  await addFromFilteredProvider();
  expect(node(followAdded).textContent).toBe('Show in model picker');
  expect(loadPreferences().favouriteModels).toEqual([candidate.localId]);
  act(() => {
    node(findPublic).focus();
    node(findPublic).dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', bubbles: true, cancelable: true }));
  });
  expect(document.activeElement).toBe(node(followAdded));
  await click(followAdded);
  expect(document.activeElement).toBe(node(pickerInput));
  expect(field(pickerInput).value).toBe(candidate.localId);
  expect(field('#model-serving-provider').value).toBe(publicGateway.id);
  expect(node(newChoice).classList.contains('is-active')).toBe(true);
  expect(node(pickerInput).getAttribute('aria-activedescendant')).toBe(node(newChoice).id);
  expect(node('[data-favourite-for="' + candidate.localId + '"]').getAttribute('aria-pressed')).toBe('true');
  expect(field().value).toBe('Keep this exact draft.');
  expect(node('.composer-attachment')).toBeTruthy();
  expect(bridge.invoke.mock.calls.map(([name]) => name)).not.toContain('set_model');
  expect(bridge.save).not.toHaveBeenCalled();
  expect(loadPreferences().favouriteModels).toEqual([candidate.localId]);
});

it('explains a hidden addition and scopes visibility to one route without changing it or the prior filter', async () => {
  await addFromFilteredProvider(true);
  expect(node('.settings-provider-models').textContent).toContain('This model is hidden');
  expect(node(followAdded).textContent).toBe('Manage visibility');
  await click(followAdded);
  expect(node(pickerInput)).toBeNull();
  expect(field(modelsSearch).value).toBe(candidate.localId);
  expect(document.activeElement).toBe(group(publicGateway.id));
  expect(host.querySelectorAll('[data-model]')).toHaveLength(1);
  expect(node(hiddenChoice).getAttribute('aria-checked')).toBe('false');
  expect(loadPreferences().hiddenModels).toEqual([candidate.localId]);
  await type(field(modelsSearch), '');
  expect(host.querySelectorAll('[data-model]')).toHaveLength(2);
  await click(backLink);
  expect(field(searchProviders).value).toBe('OpenROUTER');
  expect(document.activeElement).toBe(countLink(publicGateway.id));
  expect(node(followAdded)).toBeNull();
  await click(countLink(publicGateway.id));
  expect(field(modelsSearch).value).toBe('');
  expect(host.querySelectorAll('[data-model]')).toHaveLength(2);
  expect(loadPreferences().hiddenModels).toEqual([candidate.localId]);
  expect(bridge.invoke.mock.calls.map(([name]) => name)).not.toContain('set_model');
});

it('reflects another window’s model visibility in the filtered settings list and keeps the provider return path', async () => {
  await addFromFilteredProvider(true);
  await click(followAdded);
  expect(node(hiddenChoice).getAttribute('aria-checked')).toBe('false');
  const external = JSON.stringify({ ...loadPreferences(), hiddenModels: [] });
  localStorage.setItem(PREFS_STORAGE_KEY, external);
  await act(async () => {
    window.dispatchEvent(new StorageEvent('storage', { key: PREFS_STORAGE_KEY, newValue: external }));
  });
  expect(field(modelsSearch).value).toBe(candidate.localId);
  expect(node(hiddenChoice).getAttribute('aria-checked')).toBe('true');
  expect(localStorage.getItem(PREFS_STORAGE_KEY)).toBe(external);
  await click(backLink);
  expect(field(searchProviders).value).toBe('OpenROUTER');
  expect(bridge.invoke.mock.calls.map(([name]) => name)).not.toContain('set_model');
});

it('retains the favourite when a user explicitly reveals a hidden model and never applies it automatically', async () => {
  await addFromFilteredProvider(true);
  await click(followAdded);
  await click(hiddenChoice);
  expect(node(hiddenChoice).getAttribute('aria-checked')).toBe('true');
  expect(loadPreferences().hiddenModels).toEqual([]);
  expect(loadPreferences().favouriteModels).toEqual([candidate.localId]);
  await click(backLink);
  expect(field(searchProviders).value).toBe('OpenROUTER');
  expect(await pickerShortcut()).toBe(true);
  expect(field(pickerInput).value).toBe('');
  expect(node(newChoice)).toBeTruthy();
  expect(node('[data-model-id="' + priorRoute.id + '"]').classList.contains('is-active')).toBe(true);
  expect(bridge.invoke.mock.calls.map(([name]) => name)).not.toContain('set_model');
});

it('expires a successful handoff at the next lookup or owner change', async () => {
  await addFromFilteredProvider();
  const old = node(followAdded);
  expect(old).toBeTruthy();
  await click(findPublic);
  expect(node(followAdded)).toBeNull();
  await click(old);
  expect(node(pickerInput)).toBeNull();
  expect(bridge.invoke.mock.calls.map(([name]) => name)).not.toContain('set_model');
});

it('will not open a suggested route for a different active turn', async () => {
  await addFromFilteredProvider();
  const old = node(followAdded);
  expect(old).toBeTruthy();
  await act(async () => bridge.event?.({ payload: {
    type: 'external_prompt', workspace_path: project, session_id: SESSION_ID, message_id: MESSAGE_ID,
    text: 'Independent request',
  } }));
  expect(node(followAdded)).toBeNull();
  await click(old);
  expect(node(pickerInput)).toBeNull();
  expect(bridge.invoke.mock.calls.map(([name]) => name)).not.toContain('set_model');
});

it('limits the first visibility action to the new provider alias when another hidden name has the same prefix', async () => {
  const sibling = candidate.localId + '-mini';
  const other = provider('rival', 'stored');
  const rival = { ...other, models: [{ ...other.models[0], id: candidate.id }] };
  const original = { ...publicGateway, models: [...publicGateway.models, {
    ...publicGateway.models[0], id: sibling, label: 'Related model',
  }] };
  const routes = [priorRoute, { ...priorRoute, id: sibling }, { ...priorRoute, provider: rival.id, id: candidate.id }];
  const setup = { ...publicSetup, providers: [original, rival] };
  bridge.setup.mockResolvedValue(setup);
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ hiddenModels: [candidate.id, sibling, candidate.localId] }));
  const chat = session({ model_id: priorRoute.id });
  await mount(snapshot({ model_id: priorRoute.id, session: chat, sessions: [chat], models: routes }));
  const invoke = bridge.invoke.getMockImplementation()!;
  bridge.invoke.mockImplementation(async (name, args) => {
    if (name === 'preview_provider_models') return preview;
    if (name === 'add_provider_model') return {
      ...refreshed, models: [...routes, refreshed.models[1]],
      setup: { ...setup, providers: [{ ...original, models: [...original.models, refreshed.setup.providers[0].models[1]] }, rival] },
    };
    return invoke(name, args);
  });
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  await open();
  await click(findPublic);
  await click(publicRadio);
  await click(confirmPublic);
  await click(followAdded);
  expect(field(modelsSearch).value).toBe(candidate.localId);
  expect(host.querySelectorAll('[data-model]')).toHaveLength(1);
  expect(node(hiddenChoice).getAttribute('aria-checked')).toBe('false');
  await click('.settings-model-group-actions [role=switch]');
  expect(loadPreferences().hiddenModels).toEqual([candidate.id, sibling]);
  await type(field(modelsSearch), candidate.localId + ' ');
  expect(node('[data-model="' + sibling + '"] [role=switch]').getAttribute('aria-checked')).toBe('false');
  expect(node(hiddenChoice).getAttribute('aria-checked')).toBe('true');
  expect(bridge.invoke.mock.calls.map(([name]) => name)).not.toContain('set_model');
});

it('reveals provider actions from Settings without starting setup or looking up models', async () => {
  await openGateway();
  const search = async (query: string, control: string) => {
    const input = field('#settings-search-input');
    act(() => input.focus());
    await type(input, query);
    await act(async () => {
      input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }));
    });
    await act(async () => new Promise<void>(resolve => requestAnimationFrame(() => resolve())));
    expect(node('.settings-search-highlight'), query).toBe(node(control));
    expect(document.activeElement, query).toBe(node(control));
  };
  await search('openrouter', '[data-bundled-provider="openrouter"]');
  await search('add model', findPublic);
  for (const [query, selector] of [['LiteLLM', custom], ['default model', browse]]) {
    await search(query, selector);
    for (const init of [{ repeat: true }, { isComposing: true }, { keyCode: 229 }]) {
      const held = new KeyboardEvent('keydown', { ...init, key: 'Enter', bubbles: true, cancelable: true });
      act(() => { node(selector).dispatchEvent(held); });
      expect(held.defaultPrevented).toBe(true);
    }
  }
  await search('Search providers', searchProviders);
  await type(field(searchProviders), 'other-private-name');
  for (const query of ['OpenRouter', 'Find models', 'Google']) {
    await search(query, searchProviders);
    expect(field(searchProviders).value).toBe('other-private-name');
  }
  expect(gatewayCalls()).toEqual([]);
  expect(bridge.save).not.toHaveBeenCalled();
  expect(node('.settings-provider-actions')).toBeTruthy();
  expect(node(close)).toBeNull();
  await click('.settings-back-link');
  expect(field().value).toBe('Keep this exact draft.');
  expect(node('.composer-attachment')).toBeTruthy();
});

it('enters only the focused provider row and tabs through visible account actions in either direction', async () => {
  const { saved } = await savedAccounts(profiles, snapshot({ models: catalog() }));
  await open();
  const row = (id: string) => node('.settings-provider-row[data-provider="' + id + '"]');
  const tab = (source: HTMLElement, init: KeyboardEventInit = {}, altGraph = false) => {
    const event = new KeyboardEvent('keydown', { key: 'Tab', bubbles: true, cancelable: true, ...init });
    if (altGraph) Object.defineProperty(event, 'getModifierState', { value: (modifier: string) => modifier === 'AltGraph' });
    // Observe the row after React dispatch and before the window's Ctrl+Tab command.
    if (init.ctrlKey) host.addEventListener('keydown', key => key.stopPropagation(), { once: true });
    act(() => { source.dispatchEvent(event); });
    return event.defaultPrevented;
  };
  act(() => row('beta').focus());
  for (const init of [{ shiftKey: true }, { ctrlKey: true }, { metaKey: true }, { altKey: true },
    { isComposing: true }, { keyCode: 229 }]) expect(tab(row('beta'), init)).toBe(false);
  expect(tab(row('beta'), {}, true)).toBe(false);
  expect(tab(row('alpha'))).toBe(false);
  expect(document.activeElement).toBe(row('beta'));
  expect(tab(row('beta'))).toBe(true);
  expect(document.activeElement).toBe(action('beta'));
  expect(tab(action('beta'), { shiftKey: true })).toBe(false);
  expect(tab(action('beta'))).toBe(true);
  expect(document.activeElement).toBe(countLink('beta'));
  expect(tab(countLink('beta'))).toBe(true);
  expect(document.activeElement).toBe(account());
  expect(switchButton().disabled).toBe(true);
  expect(tab(account())).toBe(false);
  await stageProfile('Team_B');
  expect(tab(account())).toBe(true);
  expect(document.activeElement).toBe(switchButton());
  expect(tab(switchButton())).toBe(false);
  expect(tab(switchButton(), { shiftKey: true })).toBe(true);
  expect(document.activeElement).toBe(account());
  expect(tab(account(), { shiftKey: true })).toBe(true);
  expect(document.activeElement).toBe(countLink('beta'));
  act(() => row('gamma').focus());
  expect(tab(row('gamma'))).toBe(true);
  expect(document.activeElement).toBe(action('gamma'));
  expect(tab(action('gamma'))).toBe(false);
  expect(saved).not.toHaveBeenCalled();
  expect(bridge.save).not.toHaveBeenCalled();
  expect(gatewayCalls()).toEqual([]);
});

it.each([true, false])('tabs into a named gateway only when enabled (busy %s) without looking up models', async busy => {
  await openGateway({ busy });
  const row = node('[data-bundled-provider="openrouter"]');
  const tab = () => {
    const event = new KeyboardEvent('keydown', { key: 'Tab', bubbles: true, cancelable: true });
    act(() => { document.activeElement!.dispatchEvent(event); });
    return event.defaultPrevented;
  };
  act(() => row.focus());
  if (busy) {
    expect(tab()).toBe(false);
    expect(document.activeElement).toBe(row);
    expect(gatewayCalls()).toEqual([]);
    return;
  }
  for (const target of [action('openrouter'), countLink('openrouter'), node(findPublic)]) {
    expect(tab()).toBe(true);
    expect(document.activeElement).toBe(target);
  }
  expect(tab()).toBe(false);
  expect(gatewayCalls()).toEqual([]);
  expect(bridge.save).not.toHaveBeenCalled();
});
