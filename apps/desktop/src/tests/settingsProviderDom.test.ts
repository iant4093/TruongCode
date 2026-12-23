// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { AgentEvent, SetupInfo, SetupProvider, WorkspaceSnapshot } from '../contract';
import { resolveSetupDestination } from '../lib/onboarding';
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
  expect(field('#onboarding-api-key').value).toBe('');
  await click(close);
  expect(document.activeElement).toBe(action('gamma'));
  await click(browse);
  expect(node('#onboarding-provider-search')).not.toBeNull();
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
