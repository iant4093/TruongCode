import { expect, it } from 'vitest';
import { presetLabel } from '../lib/modelPresets';
import { model } from './fixtures';

const preset = { modelId: 'google/gemma-4-31b-it:free', provider: 'openrouter', effort: 'high' } as const;
const entry = model({ id: preset.modelId, provider: preset.provider,
  input_cost_per_mtok: 0, output_cost_per_mtok: 0, pricing_unknown: false });

it('uses the live price and exact provider for saved model headings', () => {
  expect(presetLabel(preset, [entry])).toBe('Gemma 4 31B (free) · high');
  for (const rates of [{ pricing_unknown: true }, { input_cost_per_mtok: 2 }, { output_cost_per_mtok: 3 }]) {
    expect(presetLabel(preset, [{ ...entry, ...rates }])).toBe('Gemma 4 31B · ' + entry.id + ' · high');
  }
  const foreign = { ...entry, provider: 'proxy', release: { name: 'Foreign', released: '2026-01-02' } };
  for (const catalog of [[], [foreign], [foreign, entry]]) {
    expect(presetLabel(preset, catalog)).toBe(entry.id + ' · high');
  }
});

it('preserves an explicit release name and the original route for default effort', () => {
  const named = { ...entry, pricing_unknown: true, release: { name: 'Free Thinking', released: '2026-01-02' } };
  expect(presetLabel({ ...preset, effort: null }, [named])).toBe('Free Thinking · ' + entry.id + ' · default');
});
