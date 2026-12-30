// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import { ModelsPanel } from '../components/SettingsPages';
import { CompactionCard } from '../components/CompactionCard';
import { DEFAULT_PREFERENCES } from '../lib/preferences';
import { model } from './fixtures';

it('keeps unavailable title, agent and summary model IDs without borrowing a price or provider', () => {
  const missing = 'openrouter/free';
  const foreign = model({ id: 'gpt-4.1', provider: 'proxy',
    release: { name: 'Foreign title', released: '2026-01-02' } });
  const host = document.body.appendChild(document.createElement('div'));
  const root = createRoot(host);
  const onSelect = vi.fn();
  const select = (id: string) => host.querySelector<HTMLSelectElement>('#' + id)!;
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  try {
    act(() => root.render(createElement(ModelsPanel, {
      models: [foreign], preferences: DEFAULT_PREFERENCES, modelBusy: false, locked: false,
      onToggleModel: vi.fn(), onShowAllModels: vi.fn(), onSetProviderVisibility: vi.fn(),
      titleModel: missing, titleModelReady: true, titleModelPending: false, titleModelError: null,
      subagentModel: null, subagentModelReady: true, subagentModelPending: false, subagentModelError: null,
      generalModel: null, generalModelReady: true, generalModelPending: false, generalModelError: null,
      onSetTitleModel: onSelect, onSetSubagentModel: onSelect, onSetGeneralModel: onSelect,
      customAgentNotices: [], customAgents: [{ name: 'helper', description: 'Review', scope: 'global',
        mode: 'primary', model: missing, tools: 'All' }],
    })));
    expect(select('settings-title-model').value).toBe(missing);
    expect(select('settings-title-model').selectedOptions[0].textContent).toBe(missing + ' (not in catalog)');
    expect(host.querySelector('.settings-custom-agents')?.textContent).toContain('Model: ' + missing);
    expect(onSelect).not.toHaveBeenCalled();

    const saved = { automatic: true, background: false, buffer: null, keep_tokens: null,
      model: missing, native_models: [] };
    const overview = { saved, effective: saved, model_available: false, window: 120000, trigger_tokens: 100000,
      native_routes: [{ model: foreign.id, provider: 'openai' as const, ready: true, active: false }],
      native_available: [foreign.id], native_active: false, native_hidden: false, native_ready: true };
    const show = (provider: string) => act(() => root.render(createElement(CompactionCard, {
      models: [{ ...foreign, provider }], controls: { overview, pending: false, loading: false, loadFailed: false,
        busy: false, locked: false, onRefresh: vi.fn(), onSave: onSelect },
    })));
    show('proxy');
    expect(select('compaction-model').value).toBe(missing);
    expect(select('compaction-model').selectedOptions[0].textContent).toBe(missing + ' (unavailable)');
    expect(select('compaction-model').selectedOptions[0].disabled).toBe(true);
    const native = () => host.querySelector('.compaction-native .compaction-line')?.textContent;
    expect(native()).toContain('OpenAI / GPT-4.1');
    expect(native()).not.toContain('Foreign title');
    show('openai');
    expect(native()).toContain('OpenAI / Foreign title · gpt-4.1');
    expect(onSelect).not.toHaveBeenCalled();
  } finally {
    act(() => root.unmount());
    host.remove();
    vi.unstubAllGlobals();
  }
});
