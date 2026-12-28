import { describe, expect, it } from 'vitest';
import type { DiscoveredModel, DiscoveryPreview, DiscoveryRequest } from '../contract';
import {
  addGatewayModels,
  editGatewayReview,
  gatewayReview,
  gatewayRows,
  filterGatewayModels,
  gatewayEvidence,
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
  it('keeps explicit u32 input limits independent of the total, displays the effective cap and strips malformed values', () => {
    for (const maxInput of [1, 1023, 272000, 0xffff_ffff]) {
      const list = gatewayList({ ...preview, models: [{ ...row, maxInput }] }, request)!;
      const review = gatewayReview(list, [row.id])!;
      expect(review.selected).toEqual([]);
      const settings = gatewayRows(review, [row.id])[0];
      expect(settings).toMatchObject({ id: row.id, maxInput, contextWindow: 128000, maxOutput: 4096 });
      expect(list.models[0].evidence).toContain(Math.min(maxInput, 128000).toLocaleString() + ' input');
      if (maxInput > 128000) expect(gatewayEvidence(settings)).toContain(maxInput.toLocaleString() + ' reported');
    }
    for (const invalid of [undefined, null, '512', false, 0, -1, 1.2, NaN, Infinity, 0x1_0000_0000]) {
      const list = gatewayList({ ...preview, models: [{ ...row, maxInput: invalid as number }] }, request)!;
      expect(list.models[0].settings).not.toHaveProperty('maxInput');
      expect(list.models[0].evidence).not.toContain('input');
    }
  });

  it('does not add or project a smaller declared context as a missing total', () => {
    for (const contextWindow of [1, 512, 1023]) {
      const tooSmall = { ...row, contextWindow, maxInput: 1 };
      const list = gatewayList({ ...preview, models: [tooSmall, alias] }, request)!;
      expect(list.models[0].undersized).toBe(true);
      expect(list.models[0].settings).toBeUndefined();
      expect(addGatewayModels('manual', list, [alias.id, row.id])).toBeNull();
      expect(gatewayReview(list, [row.id])).toBeNull();
      expect(gatewayRows({ source: list.source, models: [tooSmall], selected: [row.id] }, [row.id])).toEqual([]);
      expect(addGatewayModels('manual', list, [alias.id])).toBe('manual\n' + alias.id);
    }
  });

  it('rejects stale aliases and unexpected local prompt limits', () => {
    const local: DiscoveryRequest = { baseUrl: 'http://localhost:11434/v1', format: 'ollama', apiKey: null };
    const source = 'ollama';
    const model = { ...row, upstream: null, id: 'code:latest', maxInput: 512 };
    const list = gatewayList({ source, omitted: 0, models: [model] }, local)!;
    expect(list.models[0].settings).not.toHaveProperty('maxInput');
    const review = gatewayReview(list, [model.id])!;
    expect(editGatewayReview(review, 'modelIdsText', 'library/code')).toBeNull();
    expect(editGatewayReview(review, 'modelIdsText', 'code:latest,library/code')).toBeNull();
    expect(gatewayRows(review, ['code:latest', 'library/CODE'])).toEqual([]);
    expect(gatewayRows(review, ['CODE:latest'])).toEqual([]);
  });

  it('binds an anonymous Ollama inventory to the configured loopback base and only local chat tags', () => {
    const local: DiscoveryRequest = { baseUrl: 'http://localhost:11434/v1', format: 'ollama', apiKey: null };
    const report = (...ids: string[]): DiscoveryPreview => ({
      source: 'ollama', omitted: 0, models: ids.map((id) => ({
        ...row, id, upstream: null, contextWindow: 4096, vision: null, tools: true, reasoning: true, pdf: true,
      })),
    });
    const id = 'qwen2.5-coder:7b';
    const page = report(id, '_team/tiny:Q4_K', 'library/large:latest');
    const list = gatewayList(page, local)!;
    expect(list.models.map((item) => item.id)).toEqual([id, '_team/tiny:Q4_K', 'library/large:latest']);
    expect(list.models[0].settings).toEqual({ id, contextWindow: 4096, tools: true });
    expect(gatewayList(page, { ...local, format: 'lmstudio' })).toBeNull();
    expect(gatewayList(page, { ...local, apiKey: 'typed' })).toBeNull();
    expect(gatewayList({ ...page, source: 'models' }, local)).toBeNull();
    for (const baseUrl of ['http://127.1/v1', 'https://192.168.0.1/v1', 'https://other.test/v1',
      'http://localhost/api/v1', 'http://localhost/v1//', 'http://localhost/v1 ']) {
      expect(gatewayList(page, { ...local, baseUrl }), baseUrl).toBeNull();
    }
    for (const id of ['demo:ClOUd', 'cloudy-model', 'owner/demo:LOCAL', 'api.test/model', 'registry:443/team/model',
      'a/b/c', 'model:tag:second', 'name:', 'name/../x', 'x//y', '-team/id', 'id:+tag', 'id:-tag', 'id:@value',
      'id:sk-test', 'id:ghp_test', 'sk-key/model', 'team/GITHUB_PAT_test', 'id/名字', 'a'.repeat(81),
      'team/model:' + 't'.repeat(81), 'x'.repeat(81) + '/model', 'x'.repeat(80) + '/' + 'x'.repeat(80) + ':' + 'y'.repeat(40)]) {
      expect(gatewayList(report(id), local), id).toBeNull();
    }
    for (const other of ['LARGE', 'library/large', 'large:latest']) {
      expect(gatewayList(report('library/large:latest', other), local)).toBeNull();
      expect(addGatewayModels(other, list, ['library/large:latest'])).toBeNull();
    }
    expect(addGatewayModels('small', list, ['library/large:latest'])).toBe('small\nlibrary/large:latest');
    const ids = Array.from({ length: 32 }, (_, index) => 'model-' + index);
    expect(gatewayList({ ...report(...ids), omitted: 4064 }, local)?.models).toHaveLength(32);
    expect(gatewayList({ ...report(...ids), omitted: 4065 }, local)).toBeNull();
    expect(gatewayList(report(...ids, 'one-more'), local)).toBeNull();
  });

  it('restricts LM Studio discovery to an unambiguous loopback chat base, including prefixed deployments', () => {
    for (const [url, origin] of [
      ['http://localhost:1234/v1', 'http://localhost:1234'],
      ['https://LOCALHOST/v1/', 'https://localhost'],
      ['http://127.3.2.1:00080/inference/test-._~/v1', 'http://127.3.2.1'],
      ['https://[::1]:65535/v1', 'https://[::1]:65535'],
    ]) expect(gatewayOrigin(url, 'lmstudio')).toBe(origin);
    for (const url of [
      'https://proxy.test/v1', 'https://localhost.example/v1', 'http://localhost./v1',
      'http://127.1/v1', 'http://2130706433/v1', 'http://127.0.0.01/v1', 'http://0177.0.0.1/v1',
      'http://127.256.0.1/v1', 'http://128.0.0.1/v1', 'http://０１２７.0.0.1/v1',
      'http://[::ffff:127.0.0.1]/v1', 'http://[0:0:0:0:0:0:0:1]/v1', 'HTTP://localhost/v1',
      'http://localhost/v1 ', ' http://localhost/v1',
      'http://token@localhost/v1', 'https://localhost:1/v1?query', 'http://localhost/v1#x',
      ...[':0/v1', ':000123/v1', ':65536/v1', ':/v1', '', '/', '/v1//', '/api/v1', '/v1/v1',
        '/V1', '/API/v1/', '/prefix/api/v1', '/a//v1', '/./v1', '/../v1', '/%2e/v1', '/x\\y/v1',
        '/v1/models', '/chat:user/v1', '/api/v1/models', '/猫/v1'].map((suffix) => 'http://localhost' + suffix),
    ]) expect(gatewayOrigin(url, 'lmstudio'), url).toBeNull();
  });

  it('binds the preview to the exact list type and projects only supported LM Studio reports', () => {
    const local: DiscoveryRequest = { ...request, baseUrl: 'http://127.0.0.1:1234/v1', format: 'lmstudio' };
    const model = { ...row, id: 'local/group-4b', upstream: null, pdf: true, reasoning: true };
    const report: DiscoveryPreview = { source: 'lmstudio', models: [model], omitted: 1 };
    const list = gatewayList(report, local)!;
    expect(list.models[0].settings).toEqual({ id: model.id, contextWindow: row.contextWindow, tools: true, vision: false });
    expect(gatewayReview(list, [model.id])?.selected).toEqual([]);
    expect(gatewayList(report, { ...local, baseUrl: request.baseUrl })).toBeNull();
    expect(gatewayList({ ...report, models: [row] }, local)).toBeNull();
    for (const source of ['models', 'fallback', 'model_info'] as const) {
      expect(gatewayList({ ...report, source }, local)).toBeNull();
    }
    for (const format of ['openai', 'litellm'] as const) expect(gatewayList(report, { ...local, format })).toBeNull();
    const openai = gatewayList({ ...report, source: 'models' }, { ...local, format: 'openai' })!;
    expect(openai.models[0].settings?.contextWindow).toBe(row.contextWindow);
    expect(openai.models[0].settings?.maxOutput).toBe(row.maxOutput);
  });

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

  it('keeps settings separate from IDs, prices and aliases, with strict effort and token bounds', () => {
    const models = [
      { ...row, reasoning: null, efforts: ['minimal', 'high', 'persistent', 'high', 'max', 'unknown'],
        tools: false, contextWindow: 1024, maxOutput: 1024, raw: { secret: 'discard' } },
      { ...alias, reasoning: false, efforts: ['medium'], maxOutput: 65536 },
      { ...row, id: 'upper', contextWindow: 10_000_000, maxOutput: 1_000_000,
        reasoning: true, efforts: ['persistent'], tools: null, vision: null },
      { ...row, id: 'empty', contextWindow: 1023, maxOutput: 1_000_001, reasoning: 'false', tools: 'no',
        vision: 1, pdf: '', efforts: ['persistent'] },
      { ...row, id: 'fractional', contextWindow: 128000.3, maxOutput: 1.2, reasoning: null,
        efforts: ['low', 'medium', 'xhigh'], vision: true },
    ] as DiscoveredModel[];
    const list = gatewayList({ ...preview, models }, request)!;
    const ids = models.map(({ id }) => id);
    const review = gatewayReview(list, ids)!;
    expect(review.selected).toEqual([]);
    const projected = gatewayRows(review, ids, 65536);
    expect(projected).toEqual([
      { id: row.id, contextWindow: 1024, maxOutput: 1024, tools: false, vision: false, efforts: ['minimal', 'high', 'max'] },
      { id: alias.id, reasoning: false, pdf: true, maxOutput: 65536 },
      { id: 'upper', contextWindow: 10_000_000, maxOutput: 1_000_000, reasoning: true },
      { id: 'fractional', tools: true, vision: true, efforts: ['low', 'medium', 'xhigh'] },
    ]);
    expect(gatewayRows(review, [alias.id], 65535)).toEqual([{ id: alias.id, reasoning: false, pdf: true }]);
    expect(gatewayRows(review, [alias.id, row.id])).toEqual([projected[1], projected[0]]);
    expect(gatewayRows(review, [row.id, row.id])).toEqual([]);
    expect(gatewayRows({ ...review, models: [...review.models, review.models[0]] }, ids)).toEqual([]);
    expect(gatewayReview(list, ['unknown'])).toBeNull();
    expect(gatewayReview(list, [row.id, row.id])).toBeNull();
    expect(gatewayReview(list, ['empty'])).toBeNull();
    expect(JSON.stringify(review)).not.toContain('discard');
    expect(JSON.stringify(review)).not.toContain('meta/llama');
  });

  it('retires old selections on edits and never assigns settings to a retyped, hidden or manual ID', () => {
    const list = gatewayList(preview, request)!;
    const review = { ...gatewayReview(list, [alias.id, row.id])!, selected: [alias.id] };
    for (const field of ['apiKey', 'baseUrl', 'id'] as const) expect(editGatewayReview(review, field, '')).toBeNull();
    expect(editGatewayReview(review, 'contextWindowText', '3333')?.selected).toEqual([]);
    const reordered = editGatewayReview(review, 'modelIdsText', row.id + ',' + alias.id)!;
    expect(reordered.selected).toEqual([]);
    const only = editGatewayReview(reordered, 'modelIdsText', 'manual,' + alias.id)!;
    expect(gatewayRows(only, ['manual', row.id, alias.id]).map((item) => item.id)).toEqual([alias.id]);
    expect(editGatewayReview(only, 'modelIdsText', '')).toBeNull();
    expect(gatewayRows(null, [row.id])).toEqual([]);
    expect(gatewayRows(only, [alias.id], 0)).toEqual([]);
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
