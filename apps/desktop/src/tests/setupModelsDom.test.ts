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
