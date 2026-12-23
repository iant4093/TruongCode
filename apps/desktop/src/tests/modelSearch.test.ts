import { describe, expect, it } from 'vitest';
import { model } from './fixtures';
import { buildModelPicker, isFreeModel, modelSearchHaystack } from '../lib/modelPicker';
import { groupModelsByProvider } from '../lib/settings';
import { incompatiblePreset } from '../lib/modelPresets';
import { firstModelChoices, matchModels } from '../lib/modelSearch';
import { modelName, modelRelease, modelRoutes } from '../lib/modelLabel';
import { generalModelLabel, subagentModelLabel, titleModelLabel } from '../lib/settings';
import { modelDisplayLabel, modelOptions } from '../lib/view';

it('uses verified release metadata for all role labels without losing the original route or old-host fallback', () => {
  const release = { name: 'Série 4.2', family: 'field', released: '2025-07-12' };
  const first = model({ id: 'opaque-a', provider: 'openai', release });
  const rows = [first, model({ id: 'opaque-b', provider: 'openai', release })];
  expect(modelDisplayLabel(rows, first.id)).toBe('OpenAI / Série 4.2');
  expect(modelOptions(rows, first.id)).toEqual([
    ['opaque-a', 'Série 4.2 · opaque-a', 'OpenAI'],
    ['opaque-b', 'Série 4.2 · opaque-b', 'OpenAI'],
  ]);
  for (const label of [titleModelLabel, subagentModelLabel, generalModelLabel]) {
    expect(label(rows, first.id)).toBe('OpenAI / Série 4.2 · opaque-a');
    expect(label(rows, 'opaque-b')).toBe('OpenAI / Série 4.2 · opaque-b');
    expect(label(rows, null)).toBe('Automatic');
  }
  expect(modelRoutes([...rows, { ...first, provider: 'changed' }]).get(first.id)).toBe(first);
  expect(modelName({ ...first, release: { ...release, name: first.id } }, 'route')).toBe(first.id);
  release.name = 'Série 4.3';
  expect(modelName(first)).toBe('Série 4.3');
  release.name = 'unsafe\nhidden';
  expect(modelName(first, 'route')).toBe(modelName({ ...first, release: undefined }));
  expect(modelDisplayLabel(rows, first.id)).not.toContain('unsafe');
});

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

describe('published release names and families', () => {
  const release = { name: 'Horizon 8.5 Rapid', family: 'northern-lights', released: '2024-02-29' };
  const first = model({ id: 'route-x', provider: 'local', release });
  const older = model({ id: 'route-prev', provider: 'local', release: { ...release, released: '2022-06-01' } });
  const relay = model({ id: 'mirror/route-y', provider: 'gateway', release });

  it('finds names, versions, serving providers and family tokens without collapsing older releases', () => {
    const data = [first, older, relay];
    for (const query of ['northern lights', 'Rapid ８.５', 'lights horizon', '8-5 Horizon']) {
      const picker = buildModelPicker(data, { ...options, query, favouriteIds: [older.id] });
      expect(picker.rows.map((row) => row.id)).toEqual([older.id, first.id, relay.id]);
      expect(picker.preferred).toBe(first.id);
      expect(picker.rows[0].name).toBe(release.name);
      expect(groupModelsByProvider(data, query).matching).toBe(3);
    }
    expect(matchModels(data, 'gateway northern-lights').matches).toEqual([relay]);
    expect(matchModels(data, '2024').matches).toEqual([]);
    expect(matchModels(data, '5 rapid').matches).toEqual([]);
    expect(matchModels(data, first.id).matches).toEqual([first]);
    expect(modelSearchHaystack(first)).toContain('horizon 8.5 rapid northern-lights');
    expect(buildModelPicker(data, { ...options, providerFilter: 'local', hiddenIds: [first.id], query: 'horizon' })
      .rows.map((row) => row.id)).toEqual([older.id]);
  });

  it('keeps an exact raw ID ahead of two identical friendly names and family labels', () => {
    const exact = model({ id: 'Horizon 8.5 Rapid', provider: 'gateway' });
    const family = model({ id: release.family, provider: 'local' });
    const models = [first, older, exact, family];
    for (const row of [exact, family]) {
      expect(matchModels(models, row.id).preferred).toBe(row.id);
      expect(matchModels(models, row.id.toUpperCase()).preferred).toBe(row.id);
    }
    const other = { ...first, provider: 'other', release: { ...release, name: 'Later duplicate' } };
    expect(buildModelPicker([...models, other], { ...options, query: 'later duplicate' }).rows).toEqual([]);
  });

  it('invalidates release aliases and recording capabilities in place and preserves non-Latin labels', () => {
    const row = model({ id: 'opaque-route', release: { ...release }, input_media: { recordings: 'audio' } });
    const find = (query: string) => matchModels([row], query).matches;
    expect(find('Horizon audio')).toEqual([row]);
    row.release!.name = '星雲 ４';
    row.release!.family = 'Café';
    row.input_media!.recordings = 'audio_video';
    expect(find('星雲 4 video')).toEqual([row]);
    expect(find('CAFE\u0301')).toEqual([row]);
    expect(find('horizon')).toEqual([]);
    expect(find('northern')).toEqual([]);
    row.input_media!.recordings = null;
    expect(find('video')).toEqual([]);
    row.release!.released = '2025-02-29';
    expect(find('星雲')).toEqual([]);
    row.release = undefined;
    expect(find('Café')).toEqual([]);
    expect(find('opaque-route')).toEqual([row]);
  });

  it('drops invalid display metadata as a unit without hiding an otherwise usable route', () => {
    expect(modelRelease(release)).toEqual(release);
    expect(modelRelease({ name: 'Série ２', released: '2000-02-29' })?.name).toBe('Série ２');
    for (const change of [
      { name: ' ' }, { name: ' Guide' }, { name: 'Blue\nNew' }, { name: '\u202eabc' },
      { name: '語'.repeat(43) }, { name: '<b>Title</b>' }, { family: 'bad family' }, { family: '' },
      { released: '0000-01-01' }, { released: '1900-02-29' }, { released: '2025-4-5' },
      { released: '2025-04-31' }, { released: '2026-01-01T00:00:00Z' },
    ]) {
      const invalid = { ...release, ...change };
      expect(modelRelease(invalid)).toBeUndefined();
      const picker = buildModelPicker([{ ...first, release: invalid }], { ...options, query: first.id });
      expect(picker.rows[0].release).toBeUndefined();
      expect(picker.rows[0].id).toBe(first.id);
      expect(picker.rows[0].name).not.toBe(release.name);
    }
  });
});

describe('indexed model fields and stable provider selection', () => {
  it('invalidates names, versions, provider and nested media changed in place', () => {
    const row = model({ id: 'alpha-zebra-6.3', provider: 'first', input_media: { images: ['image/jpeg'], pdf: 'gateway' } });
    const search = (query: string) => matchModels([row], query).matches;
    expect(search('zebra 6.3 first jpg ocr')).toEqual([row]);
    row.id = 'omega-gamma-7.2';
    row.provider = 'second';
    row.input_media!.images![0] = 'image/webp';
    row.input_media!.pdf = 'native';
    expect(search('7.2 gamma webp second native')).toEqual([row]);
    for (const text of ['6.3', 'first', 'jpg', 'zebra', 'ocr', 'gateway']) expect(search(text)).toEqual([]);
    row.input_media!.images!.push('image/png');
    expect(search('png webp')).toEqual([row]);
    row.input_media!.images!.length = 0;
    expect(search('webp')).toEqual([]);
    row.input_media = undefined;
    expect(search('pdf')).toEqual([]);
  });

  it('keeps independent records for equal ids across replacements and fresh catalogs', () => {
    const old = model({ id: 'stable', provider: 'retired' });
    const next = model({ id: old.id, provider: 'fresh', input_media: { pdf: 'parsed' } });
    for (const models of [[old], [next], [old], [next]]) {
      const result = matchModels(models, 'fresh parsed');
      expect(result.matches).toEqual(models[0] === old ? [] : [next]);
      expect(result.preferred).toBe(models[0] === old ? undefined : 'stable');
    }
    expect(firstModelChoices([old, next])).toEqual([old]);
    expect(firstModelChoices([next, old])).toEqual([next]);
  });

  it('deduplicates before search, provider filters, hidden choices and preset checks', () => {
    const first = model({ id: 'shared', provider: 'alpha' });
    const later = model({ id: 'shared', provider: 'beta', input_media: { pdf: 'native' } });
    const different = model({ id: 'distinct', provider: 'beta' });
    const original = [first, different];
    expect(firstModelChoices(original)).toBe(original);
    const rows = [first, later, different, later];
    expect(groupModelsByProvider(rows, 'beta')).toEqual({
      total: 2, matching: 1, groups: [{ providerId: 'beta', providerLabel: 'Beta', models: [different] }],
    });
    expect(groupModelsByProvider(rows, 'native').groups).toEqual([]);
    expect(groupModelsByProvider(rows, '').groups.map((g) => g.models)).toEqual([[first], [different]]);
    expect(buildModelPicker(rows, { ...options, query: 'native' }).rows).toEqual([]);
    expect(buildModelPicker(rows, { ...options, query: '', providerFilter: 'beta' }).rows.map((r) => r.id))
      .toEqual([different.id]);
    expect(buildModelPicker(rows, { ...options, hiddenIds: [first.id], query: 'shared' }).rows).toEqual([]);
    const stale = { modelId: 'shared', provider: 'beta', effort: null };
    expect(incompatiblePreset(stale, rows, [])).toBe('Model or provider unavailable');
    expect(incompatiblePreset({ ...stale, provider: 'alpha' }, rows, [])).toBeUndefined();
    expect(incompatiblePreset({ ...stale, provider: 'alpha' }, rows, ['shared'])).toBe('Hidden in Models');
    expect(incompatiblePreset(stale, [later, first], [])).toBeUndefined();
  });
});
