import { expect, it, vi } from 'vitest';
import type { ModelSetupReview, SetupInfo, SetupProvider } from '../contract';
import { buildModelPicker } from '../lib/modelPicker';
import {
  checkModelProviders, insecureModelOrigin, keyHint, matchesModelReview, sameCheckedModel,
  type CheckedModel,
} from '../lib/modelSetup';
import { model } from './fixtures';

function catalog() {
  const models = ['openai', 'openrouter', 'local', 'anonymous'].map((provider, index) => model({
    provider, id: provider + '/model', supports_tools: index === 0, input_media: { pdf: 'native' },
  }));
  const providers: SetupProvider[] = models.map((row, index) => ({
    id: row.provider, label: 'Same label', description: 'PRIVATE', key_placeholder: 'PRIVATE',
    env_var: 'PRIVATE', key_url: null, key_source: index === 1 ? 'missing' : index === 0 ? 'environment' : 'stored',
    key_required: index < 2, custom: index >= 2, recommended_model: 'ignored',
    models: [{
      id: row.id, label: 'Repeated name', context_window: row.context_window, reasoning: true,
      supports_tools: row.supports_tools, input_media: { pdf: 'native' },
    }],
  }));
  const workspace = 'C:/Work/Project';
  const info: SetupInfo = {
    workspace_key: workspace, workspace_path: 'C:\\Work\\Project', configured_model: null,
    preferred_provider: models[0].provider, providers,
  };
  return { workspace, models, info, route: models[1], provider: providers[1], row: providers[1].models[0] };
}

it('checks the actual route without reading setup labels, secrets, URLs, recommendations or display paths', () => {
  const { workspace, models, info, route, provider, row } = catalog();
  const read = vi.fn(() => { throw new Error('Private field read'); });
  for (const prop of ['label', 'description', 'env_var', 'key_url', 'key_placeholder', 'recommended_model']) {
    Object.defineProperty(provider, prop, { get: read });
  }
  Object.defineProperty(row, 'label', { get: read });
  const check = checkModelProviders(workspace, models, info);
  expect(check?.routes.size).toBe(4);
  expect(check?.routes.get(route.id)).toEqual({
    id: route.id, provider: route.provider, source: 'missing', required: true, custom: false,
  });
  expect(models.map((m) => keyHint(check?.routes.get(m.id)))).toEqual([
    'Environment key', 'Key not detected', 'No API key required', 'No API key required',
  ]);
  expect([...check!.detectedOrOptional]).toEqual([models[0].id, models[2].id, models[3].id]);
  expect(JSON.stringify([...check!.routes.values()])).not.toMatch(/PRIVATE|Project/);
  expect(read).not.toHaveBeenCalled();
  expect(checkModelProviders('C:/work/Project', models, info)).toBeNull();
  expect(checkModelProviders(workspace, models, { ...info, workspace_path: '../alias' })).toBeNull();
});

it.each([
  'changed provider', 'duplicate provider', 'duplicate declaration', 'alias', 'stale route',
  'unlisted', 'retired', 'unknown source', 'tools', 'context', 'input limit', 'reasoning', 'media',
])('withholds local hints on a %s without redirecting or hiding an ordinary choice', (kind) => {
  const { workspace, models, info, route, provider, row } = catalog();
  switch (kind) {
    case 'changed provider': provider.id = 'another'; break;
    case 'duplicate provider': info.providers.push({ ...provider, models: [] }); break;
    case 'duplicate declaration': provider.models.push({ ...row }); break;
    case 'alias': info.providers[0].models.push({ ...row }); break;
    case 'stale route': models.push({ ...route, provider: 'another' }); break;
    case 'unlisted': provider.models = []; break;
    case 'retired': Object.assign(row, { retired_replacement: models[0].id }); break;
    case 'unknown source': Object.assign(provider, { key_source: 'automatic' }); break;
    case 'tools': row.supports_tools = !row.supports_tools; break;
    case 'context': row.context_window += 1; break;
    case 'input limit': route.max_input = 120_000; row.max_input = 96_000; break;
    case 'reasoning': row.reasoning = false; break;
    case 'media': row.input_media = { pdf: 'gateway' }; break;
  }
  const check = checkModelProviders(workspace, models, info);
  expect(check?.routes.has(route.id)).toBe(false);
  expect(check?.detectedOrOptional.has(route.id)).toBe(false);
  expect(keyHint(check?.routes.get(route.id))).toBe('Key status unknown');
  const ordinary = buildModelPicker(models, {
    currentModelId: models[0].id, favouriteIds: [], hiddenIds: [], query: route.id,
  });
  expect(ordinary.preferred).toBe(route.id);
});

it('combines visible model IDs, exact routes, query, favourites, and the optional key filter', () => {
  const { workspace, models, info, route } = catalog();
  const result = checkModelProviders(workspace, models, info)!;
  const input = {
    hiddenIds: [models[2].id], favouriteIds: [route.id], query: 'model',
    currentModelId: route.id, eligible: result.detectedOrOptional,
  };
  expect(buildModelPicker(models, input).rows.map((row) => row.id)).toEqual([models[0].id, models[3].id]);
  const empty = buildModelPicker(models, { ...input, providerFilter: route.provider });
  expect(empty.rows).toEqual([]);
  expect(empty.providers.some((entry) => entry.id === route.provider)).toBe(true);
  const ordinary = buildModelPicker(models, { ...input, providerFilter: route.provider, eligible: undefined });
  expect(ordinary.rows.map((row) => row.id)).toEqual([route.id]);
});

it('does a linear join even with repeated labels in a large catalog', () => {
  const { workspace, models, info, provider, row } = catalog();
  let reads = 0;
  const large = Array.from({ length: 4500 }, (_, i) => ({ ...models[1], id: 'model-' + i }));
  provider.models = large.map((entry) => ({ ...row, get id() { reads++; return entry.id; } }));
  expect(checkModelProviders(workspace, large, info)?.routes.size).toBe(large.length);
  expect(reads).toBeLessThan(large.length * 10);
});

const route: CheckedModel = {
  id: 'one', provider: 'provider', required: true, source: 'missing', custom: false,
};
const review: ModelSetupReview = {
  model_id: route.id, provider: route.provider, review_id: 'abcdef12-1234-4567-890a-123456abcdef',
  origin: 'https://example.test:8181', key_source: route.source, key_required: route.required,
};

it('accepts only the exact checked target, key policy and current review', () => {
  expect(sameCheckedModel(route, { ...route })).toBe(true);
  expect(sameCheckedModel(route, { ...route, custom: true })).toBe(false);
  expect(sameCheckedModel(route, { ...route, source: 'stored' })).toBe(false);
  expect(sameCheckedModel(route)).toBe(false);
  expect(matchesModelReview(route, review)).toBe(true);
  for (const changed of [
    { model_id: 'other' }, { provider: 'other' }, { key_source: 'environment' as const },
    { key_required: false }, { review_id: 'bad' },
  ]) expect(matchesModelReview(route, { ...review, ...changed })).toBe(false);
});

it('binds a checked environment route to the safe variable, source and explicit ticket policy', () => {
  const { workspace, models, info, provider, route: row } = catalog();
  Object.assign(provider, { env_only: true, env_var: 'TRUSTED_KEY' });
  const current = () => checkModelProviders(workspace, models, info)!;
  const checked = current().routes.get(row.id)!;
  expect(checked.environment).toBe('TRUSTED_KEY');
  expect(keyHint(checked)).toBe('Environment missing');
  expect(current().detectedOrOptional.has(row.id)).toBe(false);
  const ticket = { ...review, provider: row.provider, model_id: row.id, env_only: true };
  expect(matchesModelReview(checked, ticket)).toBe(true);
  expect(matchesModelReview(checked, { ...ticket, env_only: false })).toBe(false);
  expect(matchesModelReview(route, { ...review, env_only: true })).toBe(false);
  for (const value of ['', 'A=B', 'A\n', ' PRIVATE', 'a'.repeat(129), 'variable\u2066', '1KEY', 'a.b']) {
    provider.env_var = value;
    const fresh = current().routes.get(row.id)!;
    expect(fresh.environment).toBe('the configured environment variable');
    expect(sameCheckedModel(checked, fresh)).toBe(false);
  }
  provider.env_var = '_' + 'x'.repeat(127);
  provider.key_source = 'environment';
  expect(current().routes.get(row.id)?.environment).toBe(provider.env_var);
  expect(current().detectedOrOptional.has(row.id)).toBe(true);
  for (const patch of [{ key_source: 'stored' }, { key_required: false }, { env_only: 'yes' }, { env_only: null }]) {
    Object.assign(provider, { env_only: true, key_required: true, key_source: 'environment' }, patch);
    expect(current().routes.has(row.id)).toBe(false);
    expect(current().detectedOrOptional.has(row.id)).toBe(false);
  }
});

it.each([
  'https://example.test/api', ' https://example.test', 'https://user:pass@example.test',
  'https://example.test#token', 'https://example.test?query', 'http://example.test:0',
  'file:///etc/passwd', 'https://example.test:443', 'https://example.test\n', 'javascript:alert(1)',
])('rejects noncanonical or sensitive origins (%s)', (origin) => {
  expect(matchesModelReview(route, { ...review, origin })).toBe(false);
});

it.each([
  ['http://localhost', false], ['http://127.1.2.3:8888', false], ['http://[::1]', false],
  ['https://example.test', false], ['http://127.0.0.1.example.test', true],
  ['http://localhost.example.test', true], ['http://192.168.0.1', true], ['http://[::]', true],
] as const)('checks whether %s is unencrypted outside loopback', (origin, expected) => {
  expect(matchesModelReview(route, { ...review, origin })).toBe(true);
  expect(insecureModelOrigin(origin)).toBe(expected);
});
