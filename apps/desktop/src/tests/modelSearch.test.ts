import { describe, expect, it } from 'vitest';
import { model } from './fixtures';
import { buildModelPicker, isFreeModel } from '../lib/modelPicker';
import { groupModelsByProvider } from '../lib/settings';
import { matchModels } from '../lib/modelSearch';

const catalog = [
  model({ id: 'gpt-5.6-sol', provider: 'openai' }),
  model({ id: 'openai/gpt-6.3-sol', provider: 'openrouter' }),
  model({ id: 'claude-opus-4-6', provider: 'anthropic' }),
  model({ id: 'google/gemini-3-pro', provider: 'openrouter' }),
  model({ id: 'gemini-pro-3', provider: 'google' }),
  model({ id: 'o3-mini', provider: 'openai' }),
  model({ id: 'gpt-4o', provider: 'openai' }),
  model({ id: 'deepseek-r1', provider: 'local' }),
  model({ id: 'Qwen2.5-7B', provider: 'local' }),
  model({ id: 'llama-3.1-405B', provider: 'local' }),
  model({ id: 'meta/muse-ember-1.1:free', provider: 'openrouter' }),
];
const options = { currentModelId: 'gpt-4o', favouriteIds: ['o3-mini'], hiddenIds: [] };

describe('model search in the chooser and Settings', () => {
  it.each([
    ['sol6', 'openai/gpt-6.3-sol'], ['6sol', 'openai/gpt-6.3-sol'],
    ['Sol 6.3', 'openai/gpt-6.3-sol'], ['6 3 Sol', 'openai/gpt-6.3-sol'],
    ['6.3sol GPT', 'openai/gpt-6.3-sol'], ['open-router 6sol', 'openai/gpt-6.3-sol'],
    ['gpt56', 'gpt-5.6-sol'], ['sol 5 6', 'gpt-5.6-sol'],
    ['opus46', 'claude-opus-4-6'], ['4-6opus', 'claude-opus-4-6'],
    ['4.6 claude Opus', 'claude-opus-4-6'], ['opus 4 6', 'claude-opus-4-6'],
    ['4o', 'gpt-4o'], ['o3', 'o3-mini'], ['r1', 'deepseek-r1'],
    ['7b 2.5', 'Qwen2.5-7B'], ['405b 3.1', 'llama-3.1-405B'],
    ['OpenRouter EMBER1.1 free', 'meta/muse-ember-1.1:free'],
  ])('matches %s to the right version and provider', (query, id) => {
    const result = buildModelPicker(catalog, { ...options, query });
    expect(result.rows.map((row) => row.id)).toEqual([id]);
    expect(result.preferred).toBe(id);
    expect(groupModelsByProvider(catalog, query).groups.flatMap((group) => group.models.map((m) => m.id)))
      .toEqual([id]);
  });

  it('uses the supplied spelling if two ids differ only by case', () => {
    const models = [model({ id: 'local-model' }), model({ id: 'Local-Model' })];
    expect(matchModels(models, ' Local-Model ').preferred).toBe('Local-Model');
  });

  it.each([NaN, Infinity, -1])('does not advertise an unknown price (%s) as free', (price) => {
    expect(isFreeModel({ input_cost_per_mtok: price, output_cost_per_mtok: 0 })).toBe(false);
    expect(isFreeModel({ input_cost_per_mtok: 0, output_cost_per_mtok: price })).toBe(false);
  });

  it('prefers an exact id over a friendly alias while preserving favourites and excluding hidden rows', () => {
    const alias = model({ id: 'alias/gpt-4o', provider: 'openrouter' });
    const exact = model({ id: 'gpt-4o', provider: 'openai' });
    const models = [alias, exact];
    const input = { ...options, query: 'GPT-4o', favouriteIds: [alias.id] };
    const result = buildModelPicker(models, input);
    expect(result.rows.map((row) => row.id)).toEqual([alias.id, exact.id]);
    expect(result.preferred).toBe(exact.id);
    expect(buildModelPicker(models, { ...input, hiddenIds: [exact.id] }).preferred).toBe(alias.id);
    expect(buildModelPicker(models, { ...input, hiddenIds: [alias.id, exact.id] }).rows).toHaveLength(0);
  });

  it('falls back to letters in order only when no direct name exists, preserving capability searches', () => {
    const loose = model({ id: 's-o-n-n-e-t' });
    const other = model({ id: 'nonsense' });
    const direct = model({ id: 'snnt' });
    expect(matchModels([loose, other], 'snnt').matches).toEqual([loose]);
    expect(matchModels([loose, other, direct], 'snnt').matches).toEqual([direct]);
    expect(matchModels([model({ id: 'flour-esque-example' })], 'free').matches).toEqual([]);
    const gateway = model({ id: 'paper', input_media: { pdf: 'gateway' } });
    const plain = model({ id: 'plain', input_media: { pdf: 'unsupported' } });
    for (const query of ['pdf', 'ocr', 'gateway PDF']) {
      expect(matchModels([gateway, plain], query).matches).toEqual([gateway]);
    }
  });

  it('never uses a namespace number or a minor version as the requested family', () => {
    const names = [model({ id: 'route6/gpt-5.6-sol', provider: 'host6' })];
    for (const query of ['6sol', 'sol 6', 'sol6', 'sol 6.3', '???']) {
      expect(matchModels(names, query).matches).toEqual([]);
    }
  });
});
