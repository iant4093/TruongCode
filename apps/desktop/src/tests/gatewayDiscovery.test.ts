import { describe, expect, it } from 'vitest';
import type { DiscoveredModel, DiscoveryPreview, DiscoveryRequest } from '../contract';
import {
  addGatewayModels,
  filterGatewayModels,
  gatewayFailure,
  gatewayList,
  gatewayOrigin,
} from '../lib/gatewayDiscovery';
import { EMPTY_CUSTOM_PROVIDER_DRAFT, parseModelIds, validateCustomProvider } from '../lib/onboarding';

const request: DiscoveryRequest = {
  baseUrl: 'https://proxy.test/v1', apiKey: 'test-key-value', format: 'litellm',
};
const row: DiscoveredModel = {
  id: 'My_Route/LLama-3.2:8B@team+latest',
  upstream: 'meta/llama',
  contextWindow: 128000,
  maxOutput: 4096,
  tools: true,
  vision: false,
  pdf: null,
  reasoning: null,
  efforts: null,
  inputCostPerMtok: 12,
  outputCostPerMtok: 30,
};
const alias: DiscoveredModel = {
  ...row, id: '服务/別名-2', upstream: null, contextWindow: null, maxOutput: null,
  tools: null, vision: null, pdf: true, reasoning: false,
};
const preview: DiscoveryPreview = { source: 'model_info', models: [row, alias], omitted: 1 };

describe('explicit model discovery', () => {
  it('shows the recipient origin only for a safe endpoint', () => {
    expect(gatewayOrigin(' https://PROXY.test:443/sub/v1/ ')).toBe('https://proxy.test');
    expect(gatewayOrigin('http://127.0.2.1:4000/v1')).toBe('http://127.0.2.1:4000');
    expect(gatewayOrigin('http://[::1]/v1')).toBe('http://[::1]');
    expect(gatewayOrigin('http://localhost:11434')).toBe('http://localhost:11434');
    expect(gatewayOrigin('https://intranet/v1')).toBe('https://intranet');
    for (const url of [
      'https://', 'https:///bad.test', 'https://wrong.test:0', 'https://wrong.test:/v1', 'http://remote.test',
      'http://localhost.remote.test', 'http://[::2]', 'https://wrong.test/../a',
      'https://a@wrong.test', 'https://wrong.test/?key=test', 'https://wrong.test/#test',
      'https://wrong.test/%2fkey', 'https://wrong.test/https://other.test',
      'https://wrong.test\\a', 'https://wrong.test/\u202e', 'https://wrong.test/' + 'a'.repeat(2048),
    ]) expect(gatewayOrigin(url), url).toBeNull();
  });

  it('preserves manual-only LAN entry and handles custom alias punctuation literally', () => {
    const draft = {
      ...EMPTY_CUSTOM_PROVIDER_DRAFT, id: 'custom', baseUrl: 'http://myserver:9999/v1',
      modelIdsText: '~myteam/qwen:free,@org/route,paid',
    };
    expect(gatewayOrigin(draft.baseUrl)).toBeNull();
    const input = validateCustomProvider(draft, []).input!;
    expect(input.baseUrl).toBe(draft.baseUrl);
    expect(input.modelIds).toEqual(['~myteam/qwen:free', '@org/route', 'paid']);
    const models = input.modelIds.map((id) => ({ ...row, id }));
    const list = gatewayList({ ...preview, models }, request)!;
    expect(addGatewayModels('', list, input.modelIds)).toBe(input.modelIds.join('\n'));
    for (const baseUrl of [
      'https://user:password@proxy.test', 'https://proxy.test?p=value', 'https://proxy.test:0',
      'https://proxy.test/../v1', 'https://proxy.test:/', 'https://proxy.test/#address',
    ]) expect(validateCustomProvider({ ...draft, baseUrl }, []).input).toBeNull();
    for (const modelIdsText of ['too\u001blong', '漢'.repeat(67)]) {
      expect(validateCustomProvider({ ...draft, modelIdsText }, []).input).toBeNull();
    }
  });

  it('keeps aliases exact, searches both names and distinguishes false from unknown', () => {
    const list = gatewayList(preview, request)!;
    expect(list.omitted).toBe(1);
    expect(list.models.map((item) => item.id)).toEqual([row.id, alias.id]);
    expect(filterGatewayModels(list.models, 'META my_route')).toEqual([list.models[0]]);
    expect(filterGatewayModels(list.models, '別名')).toEqual([list.models[1]]);
    expect(filterGatewayModels(list.models, '   ')).toBe(list.models);
    expect(filterGatewayModels(list.models, 'other')).toEqual([]);
    expect(list.models[0].evidence).toContain('context');
    expect(list.models[0].evidence).toContain('output · tools · no images');
    expect(list.models[0].evidence).not.toContain('PDF');
    expect(list.models[1].evidence).toBe('PDF · no reasoning');
    expect(list.models[0]).not.toHaveProperty('inputCostPerMtok');
    expect(list.models[0]).not.toHaveProperty('tools');
    expect(gatewayList({ ...preview, source: 'fallback' }, request)?.source).toBe('fallback');
    expect(gatewayList({ ...preview, models: [], omitted: 4096 }, request)?.models).toEqual([]);
  });

  it('rejects malformed or ambiguous previews and strips unrelated deployment settings', () => {
    for (const id of [
      '', 'a ' + row.id, 'a,b', '../../test', 'x//y', 'x\u001b', 'x\u202er', '<img>', 'id/test-key-value',
      'x/sk-test', 'x/ghp_example', '☁', '漢'.repeat(67), 'big' + 'z'.repeat(198),
    ]) {
      expect(gatewayList({ ...preview, models: [{ ...row, id }] }, request)).toBeNull();
      expect(gatewayList({ ...preview, models: [{ ...row, upstream: id }] }, request)).toBeNull();
    }
    for (const bad of [
      null, {}, { ...preview, models: [null] }, { ...preview, omitted: -1 },
      { ...preview, omitted: 4095 }, { ...preview, source: 'models' }, { ...preview, source: '<html>' },
      { ...preview, models: [row, row] },
    ]) expect(gatewayList(bad as DiscoveryPreview, request)).toBeNull();
    const unsafe = { ...row, contextWindow: NaN, maxOutput: 4294967296, tools: 'yes',
      vision: undefined, outputCostPerMtok: 0, rawConfig: 'sensitive-value' } as unknown as DiscoveredModel;
    const list = gatewayList({ ...preview, models: [unsafe] }, request)!;
    expect(list.models[0].evidence).toBe('');
    expect(JSON.stringify(list)).not.toContain('sensitive-value');
  });

  it('only appends reviewed aliases in selection order while keeping manual text intact', () => {
    const list = gatewayList(preview, request)!;
    const manual = ' first,Second, first\n';
    const merged = addGatewayModels(manual, list, [alias.id, row.id])!;
    expect(merged).toBe(manual + alias.id + '\n' + row.id);
    expect(parseModelIds(merged)).toEqual(['first', 'Second', alias.id, row.id]);
    expect(addGatewayModels('', list, [row.id])).toBe(row.id);
    for (const selected of [[], [row.id, row.id], ['injected'], [row.upstream!]]) {
      expect(addGatewayModels(manual, list, selected)).toBeNull();
    }
    expect(addGatewayModels(merged, list, [alias.id])).toBeNull();
    const nearLimit = Array.from({ length: 63 }, (_, i) => 'id' + i).join(',');
    expect(addGatewayModels(nearLimit, list, [row.id, alias.id])).toBeNull();
    expect(parseModelIds(addGatewayModels(nearLimit, list, [row.id])!)).toHaveLength(64);
  });

  it('never echoes endpoint errors, body data or keys', () => {
    const raw = 'GET https://private.test /local/path test-key-value';
    for (const reason of [raw, Error(raw), { message: raw }, 'The gateway refused model discovery (HTTP 401). ' + raw]) {
      expect(gatewayFailure(reason)).not.toMatch(/private|local\/path|test-key-value/);
    }
    expect(gatewayFailure('The gateway refused model discovery (HTTP 403).')).toContain('Access denied');
    expect(gatewayFailure('Model discovery timed out.')).toContain('timed out');
  });
});
