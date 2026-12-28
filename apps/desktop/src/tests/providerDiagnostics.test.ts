import { describe, expect, it, vi } from 'vitest';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { ProviderDiagnostics } from '../components/ProviderDiagnostics';
import type { InputMedia, SetupInfo, SetupProvider } from '../contract';
import { providerReport } from '../lib/providerDiagnostics';
import { model } from './fixtures';

function selection() {
  const media: InputMedia = { images: ['image/png', 'image/webp'], pdf: 'gateway', recordings: 'audio' };
  const selected = model({
    id: 'PRIVATE/model', provider: 'PRIVATE-gateway', supports_tools: false,
    input_media: media, supports_thinking: false, supports_caching: false,
  });
  const other = model({ supports_fast: true, supports_tools: true });
  const board = { workspacePath: '/PRIVATE/project', modelId: selected.id, models: [other, selected] };
  const providers = board.models.map((entry, index): SetupProvider => ({
    id: entry.provider, label: 'Repeated label', description: 'PRIVATE',
    env_var: 'PRIVATE_API_KEY', key_source: index ? 'missing' : 'stored', key_url: 'https://PRIVATE',
    key_placeholder: 'PRIVATE', recommended_model: entry.id, key_required: !index, custom: !!index,
    models: [{
      id: entry.id, label: 'Repeated model', context_window: entry.context_window, reasoning: false,
      input_media: entry.input_media && { ...entry.input_media }, supports_tools: entry.supports_tools,
    }],
  }));
  const info: SetupInfo = {
    workspace_path: board.workspacePath, configured_model: other.id, preferred_provider: other.provider, providers,
  };
  return { board, selected, other, info, provider: providers[1], row: providers[1].models[0] };
}

describe('local provider diagnostics', () => {
  it('checks the prompt limit against the same setup declaration before disclosing capacities', () => {
    const { board, info, selected, row } = selection();
    selected.context_window = row.context_window = 400_000;
    selected.max_output = 128_000;
    row.max_input = 272_000;
    expect(providerReport(board, info)).toEqual({ status: 'changed' });
    selected.max_input = 272_000;
    const report = providerReport(board, info);
    expect(report).toMatchObject({ status: 'ready', limits: { input: 272_000, output: 128_000 } });
    expect(JSON.stringify(report)).not.toContain('PRIVATE');
    const panel = () => renderToStaticMarkup(createElement(ProviderDiagnostics, {
      report: providerReport(board, info), onRefresh: vi.fn(),
    }));
    expect(panel()).toContain('<dt>Input limit</dt><dd>272,000 tokens</dd>');
    expect(panel()).toContain('<dt>Output limit</dt><dd>128,000 tokens</dd>');
    row.max_input = 271_000;
    expect(providerReport(board, info)).toEqual({ status: 'changed' });
    expect(panel()).not.toMatch(/Input limit|PRIVATE|272,000/);
    selected.max_input = row.max_input = 400_001;
    expect(providerReport(board, info)).toEqual({ status: 'changed' });
  });

  it('matches only the current effective model and exact provider, ignoring preferred defaults and labels', () => {
    const { board, info, provider, row, other } = selection();
    const getter = vi.fn(() => { throw new Error('Must not read private information'); });
    for (const prop of ['label', 'env_var', 'key_placeholder', 'key_url', 'description', 'toJSON']) {
      Object.defineProperty(provider, prop, { get: getter });
    }
    Object.defineProperty(row, 'label', { get: getter });
    const report = providerReport(board, info);
    expect(report).toEqual({
      status: 'ready', key: 'missing', required: false, custom: true, tools: false, thinking: false,
      caching: false, fast: false, media: {
        images: 'PNG, WebP', pdf: 'Gateway PDF · OCR fees may apply', recordings: 'Audio except FLAC',
      },
    });
    expect(JSON.stringify(report)).not.toMatch(/PRIVATE|provider|label|url/i);
    expect(getter).not.toHaveBeenCalled();
    expect(providerReport({ ...board, modelId: other.id }, info)).toEqual({
      status: 'ready', key: 'stored', required: true, custom: false, tools: true, thinking: true,
      caching: true, fast: true, media: { images: '', pdf: '', recordings: '' },
    });
  });

  it('distinguishes absent declarations from disabled features and a saved key from an environment key', () => {
    const { selected, board, info, provider, row } = selection();
    provider.key_source = 'environment';
    row.supports_tools = selected.supports_tools = null;
    row.input_media = selected.input_media = { images: [], pdf: 'unsupported', recordings: 'audio_video' };
    expect(providerReport(board, info)).toMatchObject({
      status: 'ready', key: 'environment', tools: null,
      media: { images: 'No image support', pdf: 'No PDF support', recordings: 'Audio and video' },
    });
  });

  it('accepts the native Windows display path only with the matching live owner key', () => {
    const { board, info } = selection();
    board.workspacePath = 'C:/Work/Project';
    info.workspace_key = board.workspacePath;
    info.workspace_path = 'C:\\Work\\Project';
    expect(providerReport(board, info).status).toBe('ready');
    info.workspace_key = 'C:/Work/Other';
    expect(providerReport(board, info)).toEqual({ status: 'changed' });
    info.workspace_path = 'C:\\Work\\Other';
    expect(providerReport(board, info)).toEqual({ status: 'changed' });
  });

  it('matches the canonical Windows workspace key without folding case or accepting aliases', () => {
    const { board, info } = selection();
    board.workspacePath = info.workspace_path = 'C:/Work/Project';
    expect(providerReport(board, info).status).toBe('ready');
    for (const alias of ['c:/work/project', 'C:/Work/./Project', 'C:\\Work\\Project']) {
      info.workspace_path = alias;
      expect(providerReport(board, info)).toEqual({ status: 'changed' });
    }
    board.workspacePath = info.workspace_path = '../Project';
    expect(providerReport(board, info)).toEqual({ status: 'changed' });
  });

  it.each([
    'workspace', 'missing route', 'provider swap', 'ambiguous route', 'ambiguous provider',
    'ambiguous model', 'duplicate local model', 'missing model', 'unknown key source',
    'invalid policy', 'invalid custom flag', 'tools changed', 'context changed', 'media changed',
    'invalid images', 'invalid PDF', 'invalid recording', 'invalid model flag',
  ])('discards a stale or malformed result for %s', (reason) => {
    const { board, info, provider, row, selected } = selection();
    switch (reason) {
      case 'workspace': info.workspace_path += '/other'; break;
      case 'missing route': board.modelId = 'Other'; break;
      case 'provider swap': provider.id += '-renamed'; break;
      case 'ambiguous route': info.providers[0].models.push(row); break;
      case 'ambiguous provider': info.providers.push(provider); break;
      case 'ambiguous model': provider.models.push(row); break;
      case 'duplicate local model': board.models.push({ ...selected, provider: 'other' }); break;
      case 'missing model': provider.models.length = 0; break;
      case 'unknown key source': Object.assign(provider, { key_source: 'PRIVATE' }); break;
      case 'invalid policy': Object.assign(provider, { key_required: 'PRIVATE' }); break;
      case 'invalid custom flag': Object.assign(provider, { custom: 1 }); break;
      case 'tools changed': row.supports_tools = true; break;
      case 'context changed': row.context_window++; break;
      case 'media changed': row.input_media = { recordings: 'audio_video' }; break;
      case 'invalid images': case 'invalid PDF': case 'invalid recording': {
        const key = reason === 'invalid images' ? 'images' : reason === 'invalid PDF' ? 'pdf' : 'recordings';
        selected.input_media = row.input_media = { [key]: key === 'images' ? ['PRIVATE'] : 'PRIVATE' };
        break;
      }
      case 'invalid model flag': Object.assign(selected, { supports_fast: 'PRIVATE' }); break;
    }
    expect(providerReport(board, info)).toEqual({ status: 'changed' });
  });
});
