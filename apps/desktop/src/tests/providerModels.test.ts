import { expect, it } from 'vitest';
import type { InputMedia, ProviderModelCandidate, ProviderModelResult, ProviderModelReview, SetupInfo, SetupProvider } from '../contract';
import { matchesAddedModel, publicCatalogOrigin, publicRates, validProviderReview } from '../lib/providerModels';
import { model } from './fixtures';

const workspace = '/work/fixture';
const initial = model({ id: 'prior', provider: 'openrouter' });
const provider: SetupProvider = {
  id: 'openrouter', label: 'OpenRouter', description: '', key_source: 'stored', key_required: true,
  env_var: 'OPENROUTER_KEY', key_placeholder: '', key_url: null, custom: false, public_models: true,
  recommended_model: 'prior', models: [{ id: 'prior', label: 'Prior', reasoning: true, context_window: 200000 }],
};
const setup: SetupInfo = {
  workspace_path: workspace, providers: [provider], preferred_provider: 'openrouter', configured_model: 'prior',
};
const choice: ProviderModelCandidate = {
  id: 'org/chat', localId: 'openrouter/org/chat', tools: true, upstream: null,
  contextWindow: 8192, maxInput: 7000, maxOutput: 1024, vision: true, pdf: false, reasoning: true,
  efforts: ['low', 'high'], inputCostPerMtok: 0, outputCostPerMtok: 3,
};
const review: ProviderModelReview = {
  review_id: 'aaaa2222-1234-1234-1234-123456789012', provider: provider.id, models: [choice], omitted: 0,
};
const valid = (patch: Partial<ProviderModelReview> = {}) => validProviderReview({ ...review, ...patch }, provider, [initial]);

it('only offers an explicitly verified built-in connected gateway on its fixed public origin', () => {
  expect(publicCatalogOrigin(provider)).toBe('https://openrouter.ai');
  expect(publicCatalogOrigin({ ...provider, id: 'vercel', key_source: 'environment' })).toBe('https://ai-gateway.vercel.sh');
  for (const patch of [
    { id: 'another' }, { id: 'OpenRouter' }, { custom: true }, { key_required: false }, { env_only: true },
    { key_source: 'missing' as const }, { public_models: false }, { public_models: undefined },
  ]) expect(publicCatalogOrigin({ ...provider, ...patch })).toBeNull();
});

it('accepts up to 4096 verified models, including exact aliases, bounded IDs and unknown costs', () => {
  expect(valid()).toBe(true);
  const unknown = { ...choice, id: 'org/other', localId: 'org/other', maxInput: null,
    vision: null, pdf: null, efforts: null, inputCostPerMtok: null, outputCostPerMtok: null };
  expect(valid({ models: [choice, unknown], omitted: 4094 })).toBe(true);
  expect(publicRates(unknown)).toBe('Base rates unknown');
  expect(publicRates(choice)).toContain('$0 input · $3 output');
  const models = Array.from({ length: 4096 }, (_, i) => ({ ...choice, id: 'org/m' + i, localId: 'org/m' + i }));
  expect(valid({ models })).toBe(true);
  expect(valid({ models, omitted: 1 })).toBe(false);
  expect(valid({ models: [], omitted: 4096 })).toBe(true);
  expect(valid({ omitted: -1 })).toBe(false);
  expect(valid({ omitted: 0.1 })).toBe(false);
});

it('refuses misbound, duplicate, conflicting, partial and unverified public reviews as a whole', () => {
  expect(valid({ review_id: 'other' })).toBe(false);
  expect(valid({ provider: 'vercel' })).toBe(false);
  expect(valid({ models: [choice, { ...choice, localId: choice.id }] })).toBe(false);
  expect(valid({ models: [choice, { ...choice, id: choice.localId }] })).toBe(false);
  for (const id of ['prior', 'openrouter/prior', 'org/sk-placeholder', 'bad id', 'a\u202eb', 'a//b', 'org/選択', 'org/' + 'x'.repeat(197), 'org/']) {
    expect(valid({ models: [{ ...choice, id, localId: id }] })).toBe(false);
  }
  const invalid: Partial<ProviderModelCandidate>[] = [
    { upstream: choice.id }, { localId: 'fake/alias' }, { tools: null }, { tools: false },
    { maxInput: -1 }, { maxInput: 10_000_001 }, { contextWindow: null }, { contextWindow: 1023 }, { contextWindow: 10_000_001 },
    { maxOutput: 0 }, { maxOutput: null }, { maxOutput: 8193 }, { maxOutput: 1.1 }, { maxOutput: NaN },
    { efforts: ['high', 'high'] }, { reasoning: false }, { pdf: undefined },
    { inputCostPerMtok: null }, { inputCostPerMtok: -2 }, { outputCostPerMtok: 0 }, { outputCostPerMtok: Infinity },
  ];
  for (const patch of invalid) expect(valid({ models: [{ ...choice, ...patch }] })).toBe(false);
});

it('accepts only the exact appended model and refreshed setup without changing existing routes or defaults', () => {
  const input_media: InputMedia = { images: ['image/png', 'image/jpeg', 'image/gif', 'image/webp'], pdf: 'unsupported' };
  const added = model({ id: choice.localId, input_media,
    reasoning_variants: [{ id: 'default', label: 'Default' }, { id: 'low', label: 'Low' }, { id: 'high', label: 'High' }], provider: provider.id, context_window: 8192, max_input: 7000, max_output: 1024,
    supports_tools: true, input_cost_per_mtok: 0, output_cost_per_mtok: 3 });
  const declared = { id: added.id, input_media, label: 'Chat', context_window: 8192, max_input: 7000, reasoning: true, supports_tools: true };
  const fresh = { ...provider, models: [...provider.models, declared] };
  const result: ProviderModelResult = {
    added_model_id: added.id, models: [added, initial], setup: { ...setup, providers: [fresh] },
  };
  const matches = (patch: Partial<ProviderModelResult>, row = choice) =>
    matchesAddedModel({ ...result, ...patch }, row, provider, setup, [initial], workspace);
  expect(matches({})).toBe(true);
  const unknown = { ...choice, inputCostPerMtok: null, outputCostPerMtok: null };
  expect(matches({}, unknown)).toBe(false);
  expect(matches({}, { ...choice, maxInput: null })).toBe(false);
  expect(matches({}, { ...choice, vision: null })).toBe(false);
  expect(matches({}, { ...choice, pdf: true })).toBe(false);
  expect(matches({}, { ...choice, efforts: ['low'] })).toBe(false);
  expect(matches({ models: [{ ...added, pricing_unknown: true, output_cost_per_mtok: 0 }, initial] }, unknown)).toBe(true);
  expect(matches({ added_model_id: choice.id })).toBe(false);
  expect(matches({ setup })).toBe(false);
  expect(matches({ models: [added, { ...initial, max_output: 1234 }] })).toBe(false);
  expect(matches({ models: [{ ...added, output_cost_per_mtok: 1 }, initial] })).toBe(false);
  expect(matches({ models: [{ ...added, supports_tools: false }, initial] })).toBe(false);
  expect(matches({ setup: { ...result.setup, configured_model: added.id } })).toBe(false);
  expect(matches({ setup: { ...result.setup, workspace_path: '/other' } })).toBe(false);
  expect(matches({ setup: { ...setup, providers: [{ ...fresh, key_source: 'environment' }] } })).toBe(false);
  expect(matches({ setup: { ...setup, providers: [{ ...fresh, models: [...fresh.models, declared] }] } })).toBe(false);
});

it('accepts rolling aliases only through the qualified OpenRouter route and checks the exact shared ceiling', () => {
  for (const id of ['~org/model-latest', '~z-lab/family-latest:tee', '~lab/group-latest:free']) {
    const candidate = { ...choice, id, localId: 'openrouter/' + id, maxOutput: 1_800_000, contextWindow: 2_000_000 };
    expect(valid({ models: [candidate] })).toBe(true);
    expect(valid({ models: [{ ...candidate, localId: id }] })).toBe(false);
    expect(valid({ models: [{ ...candidate, maxOutput: 2_000_001 }] })).toBe(false);
    expect(validProviderReview({ ...review, provider: 'vercel', models: [{ ...candidate, localId: 'vercel/' + id }] },
      { ...provider, id: 'vercel' }, [initial])).toBe(false);
  }
  for (const id of ['~org/test', '~org/../model-latest', '~sk-placeholder/test-latest', '~org/test-latest:bad']) {
    expect(valid({ models: [{ ...choice, id, localId: 'openrouter/' + id }] })).toBe(false);
  }
});
