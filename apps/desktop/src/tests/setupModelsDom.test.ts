// @vitest-environment jsdom
import { act, createElement, StrictMode } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { SetupView } from '../components/SetupView';
import type { SetupProvider } from '../contract';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));

let root: Root;
let host: HTMLDivElement;
let provider: SetupProvider;
const saves = () => invoke.mock.calls.filter(([cmd]) => cmd === 'complete_setup').map(([, args]) => args);
const search = () => host.querySelector<HTMLInputElement>('#onboarding-model-search')!;
const active = () => document.getElementById(search().getAttribute('aria-activedescendant') ?? '');
const selected = () => host.querySelector<HTMLElement>('[role=option][aria-selected=true]')?.dataset.model;
const next = () => host.querySelector<HTMLButtonElement>('button[type=submit]')!;
const summary = () => host.querySelector('.onboarding-summary-model')?.textContent;
const click = (selector: string) => act(() => host.querySelector<HTMLButtonElement>(selector)!.click());
function fill(value: string, input = search()) {
  act(() => {
    input.focus();
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, value);
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
}
function press(key: string, init: KeyboardEventInit = {}) {
  const event = new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key, ...init });
  act(() => { search().dispatchEvent(event); });
  return event;
}
async function connect(fromProject?: string) {
  await act(async () => root.render(createElement(StrictMode, null, createElement(SetupView, {
    startupError: '', onReady: vi.fn(), onOpenSettings: vi.fn(), fromProject,
  }))));
  fill('vendor', host.querySelector<HTMLInputElement>('#onboarding-provider-search')!);
  click('[data-provider=vendor]');
}

beforeEach(() => {
  vi.clearAllMocks();
  provider = {
    id: 'vendor', label: 'Provider', env_var: 'TEST_KEY', key_source: 'stored', description: '',
    key_url: null, key_required: true, key_placeholder: '', recommended_model: 'default', custom: false,
    models: ['default', 'local-δ', 'remote-δ'].map((id, index) => ({
      id, label: index ? 'Delta' : 'Default', context_window: 100000, reasoning: false,
    })),
  };
  invoke.mockImplementation(async (command: string) => {
    if (command === 'get_setup_info') return {
      workspace_path: '/work', configured_model: null, preferred_provider: null, providers: [provider],
    };
    if (command === 'complete_setup') return {};
    throw Error('Unexpected setup command');
  });
  host = document.createElement('div');
  document.body.appendChild(host);
  root = createRoot(host);
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

it.each(['missing', 'stored'] as const)('keeps a %s environment-only route out of the key editor and workspace', async (key_source) => {
  Object.assign(provider, {
    env_only: true, key_source, custom: true, key_url: 'https://example.test', env_var: 'unsafe PRIVATE',
  });
  await connect();
  expect(host.textContent).toContain('Set the configured environment variable and restart TruongCode');
  expect(host.textContent).not.toMatch(/PRIVATE|Paste|saved key|Change key|Get an API key/i);
  expect(host.querySelector('#onboarding-api-key')).toBeNull();
  expect(next().disabled).toBe(true);
  fill('remote');
  press('Enter');
  act(() => { search().form!.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true })); });
  expect(summary()).toBeUndefined();
  expect(saves()).toEqual([]);
});

it('keeps the declared prompt ceiling on the selected setup route without inventing a reply limit', async () => {
  Object.assign(provider.models[1], { context_window: 400_000, max_input: 272_000 });
  await connect();
  const option = host.querySelector<HTMLElement>('[data-model="local-δ"]')!;
  expect(option.getAttribute('aria-description')).toBe('Input limit 272,000 tokens');
  expect(option.textContent).toContain('400k context');
  expect(option.textContent).toContain('272k input');
  expect(host.querySelector('[data-model="remote-δ"]')?.textContent).not.toContain('input');
  click('[data-model="local-δ"]');
  act(() => next().click());
  expect(summary()).toBe('Delta (local-δ) · 400k context · 272k input');
  expect(saves()).toEqual([]);
});

it('resolves an environment key after restarting without submitting credentials', async () => {
  Object.assign(provider, { env_only: true, key_source: 'missing' });
  await connect('/first');
  expect(next().disabled).toBe(true);
  provider = { ...provider, key_source: 'environment' };
  await connect('/next');
  expect(host.textContent).toContain('Using TEST_KEY');
  expect(host.querySelector('#onboarding-api-key')).toBeNull();
  act(() => next().click());
  expect(host.querySelector('.onboarding-summary-key')?.textContent).toContain('Using TEST_KEY');
  await act(async () => next().click());
  expect(saves()).toEqual([expect.objectContaining({ provider: 'vendor', workspace: '/next', apiKey: null })]);
});

it.each(['missing', 'renamed', 'changed policy'] as const)('rechecks a %s binding before final setup', async (state) => {
  const ordinary = state === 'changed policy';
  provider = { ...provider, env_only: !ordinary, key_source: ordinary ? 'missing' : 'environment' };
  await connect();
  if (ordinary) fill('synthetic', host.querySelector<HTMLInputElement>('#onboarding-api-key')!);
  act(() => next().click());
  provider = { ...provider, env_only: true, key_source: state === 'renamed' ? 'environment' : 'missing',
    env_var: state === 'renamed' ? 'NEW_KEY' : provider.env_var };
  await act(async () => next().click());
  expect(saves()).toEqual([]);
  expect(host.textContent).toContain('Could not verify the selected provider');
  expect(host.textContent).not.toContain('synthetic');
  expect(host.querySelector('#onboarding-api-key')).toBeNull();
});

it('discards an in-flight environment policy check after a different setup takes ownership', async () => {
  provider = { ...provider, key_source: 'environment', env_only: true };
  await connect('/before');
  act(() => next().click());
  let release!: () => void;
  invoke.mockReturnValueOnce(new Promise((resolve) => {
    release = () => resolve({
      workspace_path: '/work', configured_model: null, preferred_provider: null, providers: [provider],
    });
  }));
  act(() => next().click());
  expect(next().disabled).toBe(true);
  await connect('/after');
  expect(host.querySelector('.onboarding-key-banner')?.textContent).toContain('Using TEST_KEY');
  await act(async () => release());
  expect(saves()).toEqual([]);
  expect(next().disabled).toBe(false);
});

it('hides key echoes from complete_setup after a successful key-policy preflight', async () => {
  provider.key_source = 'missing';
  await connect();
  fill('synthetic-input', host.querySelector<HTMLInputElement>('#onboarding-api-key')!);
  act(() => next().click());
  invoke.mockResolvedValueOnce({
    workspace_path: '/work', configured_model: null, preferred_provider: null, providers: [provider],
  }).mockRejectedValueOnce(Error('Backend failure near synthetic-input private-body'));
  await act(async () => next().click());
  expect(saves()).toEqual([expect.objectContaining({ apiKey: 'synthetic-input' })]);
  expect(host.textContent).toContain('Setup failed.');
  expect(host.textContent).not.toMatch(/synthetic-input|private-body/);
});

it('never submits a hidden default from an empty search and clears back to the unchanged choice', async () => {
  await connect();
  fill('no match');
  expect(next().disabled).toBe(true);
  expect(active()).toBeNull();
  expect(search().getAttribute('aria-expanded')).toBe('false');
  expect(host.querySelector('.onboarding-model-empty')?.textContent).toContain('No models match');
  fill('x'.repeat(2000));
  expect(host.querySelector('.onboarding-model-empty')?.textContent).not.toContain(search().value);
  expect(press('Enter').defaultPrevented).toBe(true);
  act(() => { search().form!.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true })); });
  expect(summary()).toBeUndefined();
  click('.onboarding-model-empty button');
  expect(document.activeElement).toBe(search());
  expect(selected()).toBe('default');
  fill('local');
  expect(selected()).toBeUndefined();
  press('Escape');
  expect(search().value).toBe('');
  expect(selected()).toBe('default');
  expect(saves()).toEqual([]);
});

it('resolves one visible match on explicit Continue and names the exact duplicate-label ID before setup', async () => {
  await connect();
  expect(host.querySelector('.onboarding-subtitle')?.textContent).toBe('Pick a model for this workspace.');
  expect(host.querySelector('.onboarding-key-title')?.textContent).toBe('Key saved on this device');
  fill('Provider remote vendor  Δ');
  expect(next().disabled).toBe(false);
  expect(active()?.dataset.model).toBe('remote-δ');
  expect(selected()).toBeUndefined();
  act(() => next().click());
  expect(summary()).toContain('Delta (remote-δ)');
  const scope = host.querySelector('#onboarding-default-scope')!;
  expect(scope.textContent).toContain('global default for new chats');
  expect(scope.textContent).toContain('Project settings can override it');
  expect(next().getAttribute('aria-describedby')).toBe(scope.id);
  expect(host.querySelector('#onboarding-workspace')?.getAttribute('aria-describedby')?.split(' '))
    .toEqual(['onboarding-workspace-hint', scope.id]);
  expect(saves()).toEqual([]);
  await act(async () => next().click());
  expect(saves()).toEqual([expect.objectContaining({ provider: 'vendor', model: 'remote-δ', apiKey: null })]);
});

it('wraps only visible options, tracks accessible focus and preserves explicit keyboard or pointer choice', async () => {
  await connect();
  fill('Delta');
  expect(host.querySelectorAll('#onboarding-model-label')).toHaveLength(1);
  expect(search().getAttribute('role')).toBe('combobox');
  expect(document.getElementById(search().getAttribute('aria-controls')!)).toBe(host.querySelector('[role=listbox]'));
  expect(next().disabled).toBe(true);
  press('ArrowUp');
  expect(active()?.dataset.model).toBe('remote-δ');
  expect(selected()).toBe('remote-δ');
  expect(document.activeElement).toBe(search());
  press('ArrowDown');
  expect(selected()).toBe('local-δ');
  press('Enter');
  expect(summary()).toContain('Delta (local-δ)');
  click('.onboarding-back');
  expect(search().value).toBe('Delta');
  click('[data-model="remote-δ"]');
  act(() => next().click());
  expect(summary()).toContain('Delta (remote-δ)');
  expect(saves()).toEqual([]);
});

it('ignores composition, shortcuts, repeats and stale text then allows deliberate Enter on the first match', async () => {
  await connect();
  fill('delta');
  for (const init of [{ isComposing: true }, { keyCode: 229 }, { altKey: true }, { metaKey: true },
    { ctrlKey: true }, { shiftKey: true }]) {
    press('ArrowDown', init);
    press('Enter', init);
    expect(selected()).toBeUndefined();
    expect(summary()).toBeUndefined();
  }
  act(() => { search().dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true })); });
  press('Enter');
  act(() => { search().dispatchEvent(new CompositionEvent('compositionend', { bubbles: true })); });
  press('Enter', { repeat: true });
  search().value = 'no longer current';
  press('Enter');
  expect(summary()).toBeUndefined();
  fill('Delta');
  press('Enter');
  expect(summary()).toContain('Delta (local-δ)');
  expect(saves()).toEqual([]);
});

it('keeps the explicit result when a key is required and retires it with the owner', async () => {
  provider.key_source = 'missing';
  await connect('/work');
  fill('local');
  press('Enter');
  const key = host.querySelector<HTMLInputElement>('#onboarding-api-key')!;
  expect(document.activeElement).toBe(key);
  expect(selected()).toBe('local-δ');
  fill('test input', key);
  fill('remote');
  expect(key.value).toBe('test input');
  const old = search();
  await connect('/new');
  expect(old.isConnected).toBe(false);
  old.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
  expect(search().value).toBe('');
  expect(selected()).toBe('default');
  expect(host.querySelector<HTMLInputElement>('#onboarding-api-key')!.value).toBe('');
  expect(summary()).toBeUndefined();
  expect(saves()).toEqual([]);
});

it('retains keyless setup and refuses ambiguous IDs even if only one label is shown', async () => {
  provider.key_source = 'missing';
  provider.key_required = false;
  provider.custom = true;
  provider.models.push({ ...provider.models[1], label: 'Collision' });
  await connect();
  fill('Collision');
  press('Enter');
  expect(summary()).toBeUndefined();
  expect(host.querySelector('[role=alert]')?.textContent).toContain('Choose a visible model');
  fill('remote');
  press('Enter');
  expect(summary()).toContain('Delta (remote-δ)');
  await act(async () => next().click());
  expect(saves()).toEqual([expect.objectContaining({ apiKey: null, model: 'remote-δ' })]);
});
