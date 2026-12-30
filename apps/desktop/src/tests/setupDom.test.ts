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
