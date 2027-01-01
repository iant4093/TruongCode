// @vitest-environment jsdom
import { act, createElement, StrictMode } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { SetupView } from '../components/SetupView';
import type { SetupInfo } from '../contract';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));

const info: SetupInfo = {
  workspace_path: '/one', configured_model: null, preferred_provider: 'alpha',
  providers: ['alpha', 'beta', 'extra'].map((id, index) => ({
    id, env_var: 'TEST_KEY', key_source: index < 2 ? 'stored' : 'missing',
    label: index < 2 ? 'Same name' : 'Local', key_url: null, key_placeholder: '',
    key_required: index !== 2, description: 'Endpoint', recommended_model: 'default', custom: index === 2,
    models: [
      { id: 'default', label: 'Default', context_window: 10000, reasoning: false },
      { id: 'model-' + index, label: 'Delta', context_window: 10000, reasoning: false },
    ],
  })),
};
let root: Root;
let host: HTMLDivElement;
const search = () => host.querySelector<HTMLInputElement>('#onboarding-provider-search')!;
const model = () => host.querySelector<HTMLInputElement>('#onboarding-model-search')!;
const active = () => document.getElementById(search().getAttribute('aria-activedescendant') ?? '');
const heading = () => host.querySelector('#onboarding-connect-heading')?.textContent;
const row = (id: string) => host.querySelector<HTMLButtonElement>('[data-provider="' + id + '"]');
const click = (selector: string) => act(() => host.querySelector<HTMLButtonElement>(selector)!.click());
function fill(value: string, input = search(), position = value.length) {
  act(() => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, value);
    input.setSelectionRange(position, position);
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
}
function key(key: string, init: KeyboardEventInit = {}) {
  const event = new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key, ...init });
  act(() => { search().dispatchEvent(event); });
  return event;
}
async function render(fromProject?: string) {
  await act(async () => root.render(createElement(StrictMode, null, createElement(SetupView, {
    startupError: '', onReady: vi.fn(), onOpenSettings: vi.fn(), fromProject,
  }))));
}

beforeEach(async () => {
  vi.clearAllMocks();
  invoke.mockResolvedValue(info);
  host = document.createElement('div');
  document.body.appendChild(host);
  root = createRoot(host);
  await render();
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  expect(invoke.mock.calls.every(([cmd]) => cmd === 'get_setup_info')).toBe(true);
});

it('keeps focus through each typed character, opens only the exact provider and restores the same caret on Back', () => {
  expect(document.activeElement).toBe(search());
  for (const value of ['b', 'be', 'bea', 'beta']) {
    const caret = value === 'beta' ? 3 : value.length;
    fill(value, search(), caret);
    expect(document.activeElement).toBe(search());
    expect(search().selectionStart).toBe(caret);
  }
  expect(active()).toBe(row('beta'));
  expect(active()?.getAttribute('aria-label')).toContain('Same name (beta)');
  key('Enter');
  expect(heading()).toContain('Same name (beta)');
  expect(document.activeElement?.id).toBe('onboarding-connect-heading');
  click('.onboarding-back');
  expect(document.activeElement).toBe(search());
  expect(search().value).toBe('beta');
  expect(search().selectionStart).toBe(3);
  expect(active()).toBe(row('beta'));
});

it('does not guess between duplicate names and wraps only visible rows before or after Show all', () => {
  fill('same');
  expect(row('alpha')?.textContent).toContain('Same name (alpha)');
  expect(row('beta')?.textContent).toContain('Same name (beta)');
  key('Enter');
  expect(heading()).toBeUndefined();
  expect(row('extra')).toBeNull();
  key('ArrowUp');
  expect(active()).toBe(row('beta'));
  key('ArrowDown');
  expect(active()).toBe(row('alpha'));
  key('Escape');
  expect(search().value).toBe('');
  expect(active()).toBeNull();
  click('.onboarding-show-all');
  key('ArrowUp');
  expect(active()?.dataset.provider).toBe('extra');
  click('.onboarding-show-all');
  expect(active()).toBeNull();
  key('Enter');
  expect(heading()).toBeUndefined();
  expect(row('extra')).toBeNull();
});

it('shows only the related model, carries only its terms after deliberate selection and drops them on a new choice', () => {
  fill('Beta  endpoint DELTA  model-1');
  const hint = row('beta')?.querySelector('.provider-row-match')?.textContent;
  expect(hint).toBe('Matches Delta (model-1)');
  expect(row('alpha')).toBeNull();
  expect(model()).toBeNull();
  click('[data-provider=beta]');
  expect(model().value).toBe('delta model-1');
  expect(host.querySelector('[data-model=default]')).toBeNull();
  expect(host.querySelector('[data-model=model-1]')).not.toBeNull();
  fill('another search', model());
  click('.onboarding-back');
  expect(search().value).toBe('Beta  endpoint DELTA  model-1');
  fill('alpha');
  key('Enter');
  expect(model().value).toBe('');
  expect(host.querySelector('.onboarding-model-option.is-selected')?.textContent).toContain('Default');
});

it('discards stale highlights, keeps empty results bounded and returns focus when cleared', () => {
  key('ArrowDown');
  expect(active()).toBe(row('alpha'));
  fill('x'.repeat(3000));
  key('Enter');
  expect(heading()).toBeUndefined();
  expect(search().getAttribute('aria-expanded')).toBe('false');
  expect(active()).toBeNull();
  expect(host.querySelector('.onboarding-provider-empty')?.textContent).not.toContain(search().value);
  click('.onboarding-provider-empty button');
  expect(document.activeElement).toBe(search());
  expect(search().value).toBe('');
  fill('beta');
  click('[aria-label="Clear provider search"]');
  expect(document.activeElement).toBe(search());
  expect(active()).toBeNull();
});

it('preserves the query around custom setup and never leaks unsaved credentials or unrelated models into hints', () => {
  fill('model-1');
  click('.onboarding-custom-cta');
  fill('synthetic-key', host.querySelector<HTMLInputElement>('#onboarding-custom-key')!);
  fill('unrelated-identifier', host.querySelector<HTMLInputElement>('#onboarding-custom-id')!);
  click('.onboarding-back');
  expect(document.activeElement).toBe(host.querySelector('.onboarding-custom-cta'));
  expect(search().value).toBe('model-1');
  expect(row('beta')?.textContent).toContain('Matches Delta (model-1)');
  expect(host.textContent).not.toContain('synthetic-key');
  expect(host.textContent).not.toContain('unrelated-identifier');
});

it('ignores composition, shortcuts, repeats, stale input and retired owner actions', async () => {
  fill('beta');
  for (const init of [{ shiftKey: true }, { metaKey: true }, { altKey: true }, { ctrlKey: true },
    { isComposing: true }, { keyCode: 229 }, { repeat: true }]) {
    key('Enter', init);
    expect(heading()).toBeUndefined();
  }
  act(() => { search().dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true })); });
  key('Enter');
  act(() => { search().dispatchEvent(new CompositionEvent('compositionend', { bubbles: true })); });
  search().value = 'changed';
  key('Enter');
  const previous = row('beta')!;
  act(() => previous.click());
  expect(heading()).toBeUndefined();
  await render('/two');
  expect(host.querySelector('.onboarding-subtitle')?.textContent)
    .toContain('Opened from /two. Saving sets your default provider and model across projects.');
  expect(previous.isConnected).toBe(false);
  act(() => previous.click());
  expect(heading()).toBeUndefined();
  expect(search().value).toBe('');
  expect(active()).toBeNull();
});
