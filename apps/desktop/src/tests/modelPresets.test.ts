import { expect, it } from 'vitest';
import { MODEL_SLOTS, presetAction, presetLabel, slotForAction } from '../lib/modelPresets';
import { KEYMAP_ACTIONS } from '../lib/keymap';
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

it('can load preset labels before key bindings and still resolve every model slot', () => {
  expect(MODEL_SLOTS).toEqual([1, 2, 3, 4, 5, 6, 7, 8, 9]);
  for (const slot of MODEL_SLOTS) {
    const id = presetAction(slot);
    const action = KEYMAP_ACTIONS.filter(row => row.id === id);
    expect(action).toHaveLength(1);
    expect(action[0]?.defaults).toEqual({ mac: ['Alt+' + slot], other: ['Alt+' + slot] });
    expect(slotForAction(id)).toBe(slot);
    expect(slotForAction('model-preset-' + slot)).toBe(slot);
  }
  expect(slotForAction('model-preset-10')).toBeUndefined();
});
