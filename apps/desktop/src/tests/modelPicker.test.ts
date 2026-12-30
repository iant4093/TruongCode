// Searchable model picker model (T18): provider groups, Favourites section,
// hidden-model filtering, search over name/id/provider, Free badge + counts
// and keyboard index helpers.
import { describe, expect, it } from 'vitest';
import { model } from './fixtures';
import { formatTokenRate, FREE_MODEL_LABELS } from '../lib/format';
import { modelName } from '../lib/modelLabel';
import { modelDisplayLabel, modelOptions } from '../lib/view';
import { changePreset, incompatiblePreset, normalizePresets, slotForAction } from '../lib/modelPresets';
import { parsePreferences } from '../lib/preferences';
import {
  MODEL_PICKER_FAVOURITES_TITLE,
  buildModelPicker,
  edgeModelPickerIndex,
  initialModelPickerIndex,
  isFreeModel,
  modelPickerCountLabel,
  modelSearchTokens,
  moveModelPickerIndex,
} from '../lib/modelPicker';

it('retains published rates without confusing a small positive price with zero or an estimate', () => {
  expect(formatTokenRate(0)).toBe('$0');
  expect(formatTokenRate(-0)).toBe('$0');
  expect(formatTokenRate(1e-12)).toBe('$0.000000000001');
  expect(formatTokenRate(1234.5)).toBe('$1,234.5');
  expect(formatTokenRate(0.1234567890123456)).toBe('$0.1234567890123456');
  for (const value of [Number.MIN_VALUE, 2e-40, 9.999999999999998e-8, 3.25e-6, 0.00000000010,
    0.00012, 0.30000000000000004, 222.22222222222223, Number.MAX_SAFE_INTEGER, 1e32, Number.MAX_VALUE]) {
    const label = formatTokenRate(value);
    expect(label).toMatch(/^\$[\d,.]+(?:e[+-]?\d+)?$/);
    expect(label.length).toBeLessThanOrEqual(25);
    expect(Number(label.slice(1).replaceAll(',', ''))).toBe(value);
  }
  for (const invalid of [-1, NaN, Infinity, -Infinity]) expect(formatTokenRate(invalid)).toBe('—');
});

const MODELS = [
  model({ id: 'claude-sonnet-4-5', provider: 'anthropic', context_window: 200_000 }),
  model({ id: 'big-pickle', provider: 'opencode', context_window: 128_000, input_cost_per_mtok: 0, output_cost_per_mtok: 0 }),
  model({ id: 'muse-ember-1.1', provider: 'meta', context_window: 1_000_000, input_cost_per_mtok: 0, output_cost_per_mtok: 0 }),
  model({ id: 'gpt-4.1', provider: 'openai', context_window: 1_000_000, input_cost_per_mtok: 2, output_cost_per_mtok: 8 }),
  model({ id: 'openrouter/free', provider: 'openrouter', context_window: 131_072, input_cost_per_mtok: 0, output_cost_per_mtok: 0 }),
  model({ id: 'meta/muse-ember-1.1:free', provider: 'openrouter', context_window: 131_072, input_cost_per_mtok: 0, output_cost_per_mtok: 0 }),
  model({ id: 'google/gemma-4-31b-it:free', provider: 'openrouter', context_window: 131_072, input_cost_per_mtok: 0, output_cost_per_mtok: 0 }),
  model({ id: 'deepseek-chat', provider: 'deepseek', context_window: 128_000, input_cost_per_mtok: 1, output_cost_per_mtok: 2 }),
];

function build(overrides: Partial<Parameters<typeof buildModelPicker>[1]> = {}) {
  return buildModelPicker(MODELS, {
    currentModelId: 'claude-sonnet-4-5',
    favouriteIds: [],
    hiddenIds: [],
    query: '',
    ...overrides,
  });
}

function rowsFor(result: ReturnType<typeof build>, groupId: string) {
  const group = result.groups.find((entry) => entry.id === groupId);
  return group ? group.models.map((row) => row.id) : null;
}

it('keeps literal route search and distinguishes paid or unpriced routes from confirmed free titles', () => {
  const direct = { provider: 'openrouter', input_cost_per_mtok: 0, output_cost_per_mtok: 0 };
  for (const [id, title] of Object.entries(FREE_MODEL_LABELS)) {
    const neutral = title.replace(/ (?:Free|\(free\))$/, '');
    if (neutral === title) continue;
    for (const pricing_unknown of [false, undefined]) {
      expect(modelName(model({ id, ...direct, pricing_unknown }))).toBe(title);
    }
    for (const change of [
      { pricing_unknown: true }, { provider: 'opencode' }, { output_cost_per_mtok: 2 },
      { provider: 'proxy', input_cost_per_mtok: 1e-10 }, { provider: 'proxy', pricing_unknown: true },
    ]) {
      const entry = model({ id, ...direct, ...change });
      const result = buildModelPicker([entry], { currentModelId: id, favouriteIds: [], hiddenIds: [], query: id });
      expect(result.rows[0]).toMatchObject({ id, current: true, name: neutral, free: false });
      expect(modelDisplayLabel([entry], id)).toContain(' / ' + neutral);
      expect(modelOptions([entry], id)[0].slice(0, 2)).toEqual([id, neutral + ' · ' + id]);
    }
  }
});

it('respects explicit titles and retains ordinary uses of Free outside curated price suffixes', () => {
  const id = 'proxy/google/gemma-4-31b-it:free';
  const entry = model({ id, provider: 'proxy', pricing_unknown: true });
  expect(modelName(entry)).toBe('Gemma 4 31B');
  expect(modelName({ ...entry, release: { name: 'Free Thinking', released: '2026-01-02' } })).toBe('Free Thinking');
  expect(modelName({ ...entry, id: 'proxy/free-writer' })).toBe('Free Writer');
  expect(modelName({ ...entry, id: 'big-pickle' })).toBe('Big Pickle');
});

describe('model picker grouping', () => {
  it('groups by provider in catalog order with friendly titles', () => {
    const result = build();
    expect(result.groups.map((group) => group.title)).toEqual([
      'Anthropic',
      'OpenCode',
      'Meta',
      'OpenAI',
      'OpenRouter',
      'DeepSeek',
    ]);
    expect(result.groups.every((group) => group.kind === 'provider')).toBe(true);
    expect(rowsFor(result, 'provider:openrouter')).toEqual([
      'openrouter/free',
      'meta/muse-ember-1.1:free',
      'google/gemma-4-31b-it:free',
    ]);
    expect(result.rows.map((row) => row.id)).toEqual(MODELS.map((entry) => entry.id));
    expect(result.matched).toBe(MODELS.length);
    expect(result.visible).toBe(MODELS.length);
  });

  it('lifts favourites into a top Favourites section without duplicating them', () => {
    const result = build({ favouriteIds: ['gpt-4.1', 'big-pickle'] });
    expect(result.groups[0]).toMatchObject({
      id: 'favourites',
      title: MODEL_PICKER_FAVOURITES_TITLE,
      kind: 'favourites',
    });
    // Favourites keep catalog order (big-pickle before gpt-4.1).
    expect(result.groups[0]?.models.map((row) => row.id)).toEqual(['big-pickle', 'gpt-4.1']);
    expect(rowsFor(result, 'provider:openai')).toBeNull();
    expect(rowsFor(result, 'provider:opencode')).toBeNull();
    expect(rowsFor(result, 'provider:anthropic')).toEqual(['claude-sonnet-4-5']);
    // Total stays unique and counts are unchanged.
    expect(result.rows).toHaveLength(MODELS.length);
    expect(new Set(result.rows.map((row) => row.id)).size).toBe(MODELS.length);
    expect(result.matched).toBe(MODELS.length);
    expect(result.rows.find((row) => row.id === 'big-pickle')?.favourite).toBe(true);
    expect(result.rows.find((row) => row.id === 'claude-sonnet-4-5')?.favourite).toBe(false);
  });

  it('omits hidden models, including when they are the active model', () => {
    const result = build({ hiddenIds: ['claude-sonnet-4-5', 'openrouter/free'], currentModelId: 'claude-sonnet-4-5' });
    expect(result.rows.some((row) => row.id === 'claude-sonnet-4-5')).toBe(false);
    expect(result.rows.some((row) => row.id === 'openrouter/free')).toBe(false);
    expect(rowsFor(result, 'provider:anthropic')).toBeNull();
    expect(rowsFor(result, 'provider:openrouter')).toEqual([
      'meta/muse-ember-1.1:free',
      'google/gemma-4-31b-it:free',
    ]);
    expect(result.rows.some((row) => row.current)).toBe(false);
    expect(result.visible).toBe(MODELS.length - 2);
    expect(result.matched).toBe(MODELS.length - 2);
  });

  it('marks the current row, Free models, context and friendly names', () => {
    const result = build({ currentModelId: 'big-pickle' });
    const current = result.rows.find((row) => row.id === 'big-pickle');
    expect(current).toMatchObject({
      name: 'Big Pickle',
      provider: 'opencode',
      contextLabel: '128k',
      contextWindow: 128_000,
      free: false,
      current: true,
    });
    expect(result.rows.filter((row) => row.current)).toHaveLength(1);
    const paid = result.rows.find((row) => row.id === 'claude-sonnet-4-5');
    expect(paid).toMatchObject({ name: 'Claude Sonnet 4.5', free: false, contextLabel: '200k', current: false });
    expect(result.rows.find((row) => row.id === 'openrouter/free')).toMatchObject({
      name: 'OpenRouter Free',
      free: true,
      contextLabel: '131k',
    });
    expect(result.rows.find((row) => row.id === 'google/gemma-4-31b-it:free')?.name).toBe(
      'Gemma 4 31B (free)',
    );
    expect(isFreeModel({ input_cost_per_mtok: 0, output_cost_per_mtok: 0 })).toBe(true);
    expect(isFreeModel({ input_cost_per_mtok: 0, output_cost_per_mtok: 1 })).toBe(false);
    expect(isFreeModel({ input_cost_per_mtok: 1, output_cost_per_mtok: 0 })).toBe(false);
    // OpenCode's zero-cost models need an OpenCode key/plan — never a Free badge.
    expect(
      isFreeModel({ provider: 'opencode', input_cost_per_mtok: 0, output_cost_per_mtok: 0 }),
    ).toBe(false);
    expect(
      isFreeModel({ provider: 'openrouter', input_cost_per_mtok: 0, output_cost_per_mtok: 0 }),
    ).toBe(true);
  });

  it('deduplicates repeated catalog ids (first wins), including favourite ids', () => {
    const duplicated = [
      model({ id: 'dup', provider: 'meta' }),
      model({ id: 'dup', provider: 'meta' }),
      ...MODELS,
    ];
    const result = buildModelPicker(duplicated, {
      currentModelId: 'dup',
      favouriteIds: ['dup', 'dup', 'missing'],
      hiddenIds: ['dup'],
      query: '',
    });
    expect(result.rows.filter((row) => row.id === 'dup')).toHaveLength(0);
    expect(result.visible).toBe(MODELS.length);
  });
});

describe('model picker search', () => {
  it('tokenises the query and matches name, raw id and provider, case-insensitively', () => {
    expect(modelSearchTokens('  OpenRouter   FREE ')).toEqual(['openrouter', 'free']);
    expect(modelSearchTokens('   ')).toEqual([]);

    expect(build({ query: 'PICKLE' }).rows.map((row) => row.id)).toEqual(['big-pickle']);
    expect(build({ query: 'gpt-4.1' }).rows.map((row) => row.id)).toEqual(['gpt-4.1']);
    expect(build({ query: 'gemma' }).rows.map((row) => row.id)).toEqual([
      'google/gemma-4-31b-it:free',
    ]);
    // Friendly provider label and raw provider id both match.
    expect(build({ query: 'openrouter' }).rows.map((row) => row.id)).toEqual([
      'openrouter/free',
      'meta/muse-ember-1.1:free',
      'google/gemma-4-31b-it:free',
    ]);
    expect(build({ query: 'DEEPSEEK' }).rows.map((row) => row.id)).toEqual(['deepseek-chat']);
    // Multi-token search intersects name/id/provider.
    expect(build({ query: 'openrouter free' }).rows.map((row) => row.id)).toEqual([
      'openrouter/free',
      'meta/muse-ember-1.1:free',
      'google/gemma-4-31b-it:free',
    ]);
    // Raw ids count too: `meta/muse-ember-1.1:free` matches provider Meta + Muse.
    expect(build({ query: 'meta muse' }).rows.map((row) => row.id)).toEqual([
      'muse-ember-1.1',
      'meta/muse-ember-1.1:free',
    ]);
    expect(build({ query: 'zzz-nope' }).rows).toEqual([]);
  });

  it('keeps favourites first and counts matches against visible models', () => {
    const result = build({ query: 'free', favouriteIds: ['google/gemma-4-31b-it:free'] });
    expect(result.groups[0]?.kind).toBe('favourites');
    expect(result.groups[0]?.models.map((row) => row.id)).toEqual(['google/gemma-4-31b-it:free']);
    expect(result.groups[1]).toMatchObject({ id: 'provider:openrouter', kind: 'provider' });
    expect(result.rows.map((row) => row.id)).toEqual([
      'google/gemma-4-31b-it:free',
      'openrouter/free',
      'meta/muse-ember-1.1:free',
    ]);
    expect(result.matched).toBe(3);
    expect(result.visible).toBe(MODELS.length);
    expect(result.query).toBe('free');
    expect(modelPickerCountLabel(result)).toBe('3 of 8 models');
    expect(modelPickerCountLabel(build())).toBe('8 models');
    expect(modelPickerCountLabel(build({ query: 'zzz' }))).toBe('0 of 8 models');
  });

  it('excludes hidden matches from search results and the visible total', () => {
    const result = build({ query: 'free', hiddenIds: ['big-pickle', 'openrouter/free'] });
    expect(result.rows.map((row) => row.id)).toEqual([
      'meta/muse-ember-1.1:free',
      'google/gemma-4-31b-it:free',
    ]);
    expect(result.matched).toBe(2);
    expect(result.visible).toBe(MODELS.length - 2);
    expect(modelPickerCountLabel(result)).toBe('2 of 6 models');
  });
});

describe('model picker navigation helpers', () => {
  it('starts on the current row, falling back to the first row', () => {
    const result = build({ currentModelId: 'gpt-4.1' });
    const index = initialModelPickerIndex(result.rows);
    expect(index).toBe(3);
    expect(result.rows[index]?.id).toBe('gpt-4.1');
    expect(initialModelPickerIndex(build({ currentModelId: 'missing' }).rows)).toBe(0);
    expect(initialModelPickerIndex([])).toBe(-1);
  });

  it('wraps ArrowUp/ArrowDown and jumps to the edges for Home/End', () => {
    expect(moveModelPickerIndex(0, 4, 1)).toBe(1);
    expect(moveModelPickerIndex(3, 4, 1)).toBe(0);
    expect(moveModelPickerIndex(0, 4, -1)).toBe(3);
    expect(moveModelPickerIndex(2, 4, -1)).toBe(1);
    expect(moveModelPickerIndex(-1, 4, 1)).toBe(0);
    expect(moveModelPickerIndex(-1, 4, -1)).toBe(3);
    expect(moveModelPickerIndex(0, 0, 1)).toBe(-1);
    expect(edgeModelPickerIndex(4, 'first')).toBe(0);
    expect(edgeModelPickerIndex(4, 'last')).toBe(3);
    expect(edgeModelPickerIndex(0, 'first')).toBe(-1);
    expect(edgeModelPickerIndex(0, 'last')).toBe(-1);
  });

  it('moves the active row with the model when it is starred or unstarred', () => {
    const before = build({ currentModelId: 'gpt-4.1' });
    const activeId = before.rows[initialModelPickerIndex(before.rows)]?.id;
    const after = build({ currentModelId: 'gpt-4.1', favouriteIds: ['gpt-4.1'] });
    const nextIndex = after.rows.findIndex((row) => row.id === activeId);
    expect(nextIndex).toBe(0);
    expect(after.groups[0]?.models[0]?.id).toBe('gpt-4.1');
    expect(after.groups[0]?.models[0]?.current).toBe(true);
  });
});

describe('Model presets', () => {
  it('round-trips the Persistent selection and rejects its API wire value', () => {
    const valid = { slot: 2, provider: 'openai', modelId: 'gpt-6.3-astra', effort: 'persistent' };
    const invalid = { ...valid, slot: 1, effort: 'disabled' };
    expect(parsePreferences({ modelPresets: [invalid, valid] }).modelPresets).toEqual([valid]);
  });

  const profile = { modelId: 'muse-ember-1.1', provider: 'meta', effort: 'high' as const };

  it('retains stable numbers and distinct efforts across replacement, removal and reload', () => {
    const first = changePreset([], 9, profile);
    const next = changePreset(first, 2, { ...profile, effort: null });
    expect(next.map((p) => p.slot)).toEqual([2, 9]);
    const reloaded = parsePreferences({ modelPresets: next, favouriteModels: ['different'] });
    expect(reloaded.modelPresets).toEqual(next);
    expect(changePreset(next, 2, null)).toEqual(first);
    expect(changePreset(first, 9, { ...profile, effort: 'low' })).toEqual([
      { ...profile, slot: 9, effort: 'low' },
    ]);
    expect(slotForAction('model-preset-9')).toBe(9);
    expect(slotForAction('modelPreset9')).toBe(9);
    expect(slotForAction('model-preset-10')).toBeUndefined();
  });

  it('rejects invalid slots and effort values without guessing a replacement', () => {
    const valid = { ...profile, slot: 7 };
    const raw = [null, 7, {}, { ...valid, slot: 0 }, { ...valid, slot: 10 },
      { ...valid, effort: 'future' }, { ...valid, provider: '' }, { ...valid, effort: undefined },
      valid, { ...valid, effort: 'max' }];
    expect(normalizePresets(raw)).toEqual([valid]);
    expect(parsePreferences({ favouriteModels: ['a'] }).modelPresets).toEqual([]);
  });

  it('keeps hidden, missing, reassigned and incompatible entries unavailable', () => {
    const available = model({ id: profile.modelId, provider: 'meta',
      reasoning_variants: [{ id: 'default', label: 'Default' }, { id: 'high', label: 'High' }] });
    expect(incompatiblePreset(profile, [], [])).toContain('unavailable');
    expect(incompatiblePreset(profile, [{ ...available, provider: 'changed' }], [])).toContain('unavailable');
    expect(incompatiblePreset(profile, [available], [available.id])).toContain('Hidden');
    expect(incompatiblePreset(profile, [{ ...available, reasoning_variants: [] }], [])).toContain('effort');
    expect(incompatiblePreset(profile, [available], [])).toBeUndefined();
  });
});
