import { describe, expect, it } from 'vitest';
import { model } from './fixtures';
import { buildModelPicker, modelPickerCountLabel } from '../lib/modelPicker';

const gateway = model({ id: 'openai/gpt-6.3-sol', provider: 'openrouter' });
const direct = model({ id: 'gpt-6.3-sol', provider: 'openai' });
const hidden = model({ id: 'private', provider: 'private-route' });
const input = { query: '', currentModelId: direct.id, hiddenIds: [hidden.id], favouriteIds: [gateway.id] };

describe('serving provider filter', () => {
  it('counts unique visible routes before text search including favourites', () => {
    const catalog = [gateway, hidden, direct, { ...direct, provider: 'second-provider' }];
    const result = buildModelPicker(catalog, { ...input, providerFilter: 'openrouter', query: '6sol openai' });
    expect(result.providers).toEqual([
      { id: 'openrouter', label: 'OpenRouter', count: 1 },
      { id: 'openai', label: 'OpenAI', count: 1 },
    ]);
    expect(result.rows.map((entry) => entry.id)).toEqual([gateway.id]);
    expect(result.groups.map((entry) => entry.kind)).toEqual(['favourites']);
    expect(result.visible).toBe(1);
    expect(modelPickerCountLabel(result)).toBe('1 of 1 model');
    expect(result.preferred).toBe(gateway.id);
    for (const providerFilter of ['private-route', 'second-provider', 'OPENAI']) {
      expect(buildModelPicker(catalog, { ...input, providerFilter }).rows).toEqual([]);
    }
  });

  it('uses the serving provider, ignoring a vendor name at the start of another route', () => {
    const result = buildModelPicker([gateway, direct], { ...input, providerFilter: 'openai' });
    expect(result.rows.map((entry) => entry.id)).toEqual([direct.id]);
    expect(result.rows[0].current).toBe(true);
    expect(modelPickerCountLabel(result)).toBe('1 model');
    expect(result.groups[0].kind).toBe('provider');
    expect(buildModelPicker([gateway, direct], { ...input, providerFilter: null }).visible).toBe(2);
  });

  it('disambiguates identical display names for distinct configured providers', () => {
    const catalog = [model({ id: 'a', provider: 'local_gpu' }), model({ id: 'b', provider: 'local-gpu' })];
    const result = buildModelPicker(catalog, { ...input, query: 'no match' });
    expect(result.providers.map((entry) => entry.label)).toEqual(['Local GPU · local_gpu', 'Local GPU · local-gpu']);
    expect(result.matched).toBe(0);
    expect(result.visible).toBe(2);
  });
});
