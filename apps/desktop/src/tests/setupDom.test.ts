// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import { SetupView } from '../components/SetupView';
import type { SetupProvider } from '../contract';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));

const unknown = { id: 'openrouter/free', label: 'OpenRouter', context_window: 4096, reasoning: false };
const paid = { ...unknown, id: 'other', label: 'Other', free: false };
const free = { ...unknown, id: 'included', label: 'Included', free: true };
const retired = { ...free, id: 'retired', retired_replacement: 'other' };

it.each([
  ['free', [free], 1],
  ['mixed', [paid, free, retired], 1],
  ['retired', [retired, paid], 0],
  ['unknown', [unknown], 0],
  ['paid', [paid], 0],
] as const)('keeps the %s provider blurb, model badges and required key consistent', async (_, models, count) => {
  const provider: SetupProvider = {
    id: 'openrouter', label: 'OpenRouter', models: [...models], recommended_model: models[0].id,
    description: 'A gateway including free models', key_source: 'missing', key_url: null, key_placeholder: '',
    key_required: true, custom: false, env_var: 'OPENROUTER_API_KEY',
  };
  invoke.mockReset().mockResolvedValue({
    workspace_path: '/demo', preferred_provider: provider.id, configured_model: null, providers: [provider],
  });
  const host = document.body.appendChild(document.createElement('div'));
  const root = createRoot(host);
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  try {
    await act(async () => root.render(createElement(SetupView, {
      startupError: '', onReady: vi.fn(), onOpenSettings: vi.fn(),
    })));
    const row = host.querySelector<HTMLButtonElement>('[data-provider="openrouter"]')!;
    expect(row.querySelector('.provider-row-desc')?.textContent).toBe(
      count ? 'Many models, incl. free' : 'Multi-provider gateway');
    expect(row.getAttribute('aria-label')?.toLowerCase().includes('free')).toBe(count > 0);
    expect(row.textContent).toContain('OPENROUTER_API_KEY');
    act(() => row.click());
    expect(host.querySelector('#onboarding-api-key')).not.toBeNull();
    expect(host.querySelectorAll('[data-free]')).toHaveLength(count);
    expect(host.querySelector('[data-model="retired"] [data-free]')).toBeNull();
    expect(invoke.mock.calls.every(([command]) => command === 'get_setup_info')).toBe(true);
  } finally {
    act(() => root.unmount());
    host.remove();
    vi.unstubAllGlobals();
  }
});

it.each(['revision', 'model', 'workspace', 'key source', 'transient', 'rotate stored'] as const)(
  'requires the reviewed route when retrying a failed save after %s', async (change) => {
    const rotating = change === 'rotate stored';
    const provider: SetupProvider = {
      id: 'openrouter', label: 'OpenRouter', models: [paid], recommended_model: paid.id,
      description: 'A gateway', key_source: rotating ? 'stored' : 'missing', key_url: null, key_placeholder: '',
      key_required: true, custom: false, env_var: 'OPENROUTER_API_KEY', route_revision: 'a'.repeat(64),
    };
    let current = provider;
    let workspace = '/demo';
    let failures = 0;
    invoke.mockReset().mockImplementation(async (command: string) => {
      if (command === 'get_setup_info') return {
        workspace_path: workspace, preferred_provider: current.id, configured_model: null, providers: [current],
      };
      if (command !== 'complete_setup') throw Error('Unexpected command');
      if (failures++ > 0) return {};
      if (change === 'revision') current = { ...provider, route_revision: 'b'.repeat(64) };
      if (change === 'model') current = { ...provider, models: [{ ...paid, label: 'Replaced' }] };
      if (change === 'workspace') workspace = '/different';
      if (change === 'key source') current = { ...provider, key_source: 'stored' };
      throw Error('Temporary setup failure');
    });
    const host = document.body.appendChild(document.createElement('div'));
    const root = createRoot(host);
    const onReady = vi.fn();
    const saves = () => invoke.mock.calls.filter(([name]) => name === 'complete_setup').map(([, args]) => args);
    const next = () => host.querySelector<HTMLButtonElement>('.onboarding-start')!;
    vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
    try {
      await act(async () => root.render(createElement(SetupView, {
        startupError: '', onReady, onOpenSettings: vi.fn(),
      })));
      act(() => host.querySelector<HTMLButtonElement>('[data-provider="openrouter"]')!.click());
      if (rotating) act(() => [...host.querySelectorAll('button')].find((el) => el.textContent === 'Change key')!.click());
      const input = host.querySelector<HTMLInputElement>('#onboarding-api-key')!;
      const staged = 'synthetic-retry-key';
      act(() => {
        input.focus();
        Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, staged);
        input.dispatchEvent(new Event('input', { bubbles: true }));
        input.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true }));
      });
      await act(async () => input.form!.requestSubmit());
      expect(host.querySelector('#onboarding-workspace')).toBeNull();
      expect(saves()).toEqual([]);
      act(() => { input.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true })); });
      await act(async () => next().click());
      expect(host.querySelector('#onboarding-workspace')).not.toBeNull();
      await act(async () => next().click());
      expect(saves()).toMatchObject([{ apiKey: staged, routeRevision: provider.route_revision }]);
      expect(host.textContent).not.toContain(staged);
      expect(onReady).not.toHaveBeenCalled();
      if (change === 'transient' || rotating) {
        await act(async () => next().click());
        expect(saves()).toHaveLength(2);
        expect(saves()[1]).toEqual(saves()[0]);
        expect(onReady).toHaveBeenCalledTimes(1);
      } else {
        expect(host.textContent).toContain('Review the provider again before saving');
        expect(host.querySelector('#onboarding-api-key')).toBeNull();
        expect(host.querySelector('#onboarding-workspace')).toBeNull();
        expect(next()).toBeNull();
      }
    } finally {
      act(() => root.unmount());
      host.remove();
      vi.unstubAllGlobals();
    }
  });
