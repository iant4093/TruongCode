// @vitest-environment jsdom
import { act, createElement, StrictMode } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { SetupView } from '../components/SetupView';
import type { DiscoveredModel, DiscoveryPreview, SetupInfo } from '../contract';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));

const info: SetupInfo = {
  workspace_path: '/selected/project', configured_model: null, preferred_provider: null,
  providers: ['stored', 'environment'].map((source, index) => ({
    id: 'provider' + index, env_var: 'PRIVATE_KEY', label: 'Provider ' + index, description: 'Test',
    key_source: source === 'stored' ? 'stored' : 'environment', key_url: null,
    key_required: true, key_placeholder: '', recommended_model: 'built-in', custom: false,
    models: [{ id: 'built-in', label: 'Built-in', context_window: 100000, reasoning: false }],
  })),
};
const url = 'https://proxy.test/v1';
const placeholder = 'fixture-only-value';
const onReady = vi.fn();
const discover = vi.fn<() => Promise<DiscoveryPreview>>();
const calls = (command: string) => invoke.mock.calls.filter(([cmd]) => cmd === command).map(([, args]) => args);
const lookups = () => calls('discover_custom_models');

function preview(source: DiscoveryPreview['source'] = 'models', count = 4, prefix = 'Proxy'): DiscoveryPreview {
  return {
    source, omitted: 0,
    models: Array.from({ length: count }, (_, i): DiscoveredModel => ({
      id: prefix + '/' + i, upstream: 'vendor/alias-' + i, contextWindow: 32000, maxOutput: 1000,
      tools: true, vision: false, pdf: null, reasoning: false, efforts: null,
      inputCostPerMtok: 2, outputCostPerMtok: 7,
    })),
  };
}

function pending() {
  let finish!: (result: DiscoveryPreview) => void;
  discover.mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
  return async (source = 'old') => {
    await act(async () => finish(preview('models', 2, source)));
  };
}

let root: Root;
let host: HTMLDivElement;
async function render(project?: string) {
  await act(async () => root.render(createElement(StrictMode, null, createElement(SetupView, {
    startupError: '', onReady, onOpenSettings: vi.fn(), fromProject: project,
  }))));
}
const field = (id: string) => host.querySelector<HTMLInputElement | HTMLTextAreaElement>('#onboarding-custom-' + id)!;
const option = (index: number) => host.querySelectorAll<HTMLInputElement>('.gateway-model input')[index];
const button = (label: string) => [...host.querySelectorAll('button')].find((item) => item.textContent === label)!;
const click = async (label: string) => act(async () => button(label).click());
function fill(input: HTMLInputElement | HTMLTextAreaElement, value: string) {
  act(() => {
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(input), 'value')!.set!.call(input, value);
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
}
function open() {
  act(() => host.querySelector<HTMLButtonElement>('.onboarding-custom-cta')!.click());
  fill(field('id'), 'my-gateway');
  fill(field('url'), url);
}

beforeEach(async () => {
  vi.clearAllMocks();
  discover.mockReset().mockResolvedValue(preview());
  invoke.mockImplementation(async (command: string) => {
    if (command === 'get_setup_info') return info;
    if (command === 'discover_custom_models') return discover();
    if (command === 'complete_setup') return {};
    throw Error('Unexpected setup command');
  });
  host = document.createElement('div');
  document.body.appendChild(host);
  root = createRoot(host);
  await render();
  open();
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

const setting = (index: number) => host.querySelectorAll<HTMLInputElement>('.gateway-setting input')[index];

const studioUrl = 'http://localhost:1234/runner/v1/';
const ollamaUrl = 'http://127.0.0.1:11434/prefix/v1';
function ollamaPreview(): DiscoveryPreview {
  const result = localPreview();
  result.source = 'ollama';
  result.omitted = 3;
  result.models[0].id = 'library/demo:latest';
  result.models[1].id = 'dev/tiny:7b';
  return result;
}

it('focuses list types independently of selection and never sends a draft key to local Ollama inventory', async () => {
  const start = button('OpenAI-compatible');
  const studio = button('LM Studio');
  const ollama = button('Ollama');
  const key = (key: string, extra?: KeyboardEventInit) => act(() => {
    document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...extra }));
  });
  start.focus();
  key('End');
  expect(document.activeElement).toBe(ollama);
  expect(start.getAttribute('aria-pressed')).toBe('true');
  key('ArrowLeft');
  expect(document.activeElement).toBe(studio);
  key('Home');
  expect(document.activeElement).toBe(start);
  for (const init of [{ isComposing: true }, { keyCode: 229 }, { altKey: true }, { metaKey: true },
    { ctrlKey: true }, { shiftKey: true }]) {
    key('ArrowRight', init);
    expect(document.activeElement).toBe(start);
  }
  key('ArrowLeft');
  expect(document.activeElement).toBe(ollama);
  await click('Ollama');
  expect(button('Find models').disabled).toBe(true);
  expect(host.querySelector('#gateway-hint')?.textContent).toContain('http://localhost:11434/v1');
  fill(field('url'), ollamaUrl);
  fill(field('key'), placeholder);
  expect(button('Find models').disabled).toBe(true);
  await click('Find models');
  expect(lookups()).toEqual([]);
  expect(field('key').value).toBe(placeholder);
  expect(host.textContent).not.toContain(placeholder);
  fill(field('key'), 'local-no-key');
  expect(host.querySelector('#gateway-hint')?.textContent).toContain('/api/show');
  expect(host.querySelector('#gateway-hint')?.textContent).toContain('without a key');
  discover.mockResolvedValueOnce(ollamaPreview());
  await click('Find models');
  expect(lookups()).toEqual([{ baseUrl: ollamaUrl, apiKey: null, format: 'ollama' }]);
  expect(host.querySelector('.gateway-selection')?.textContent).toContain('3 entries skipped');
  expect(calls('complete_setup')).toEqual([]);
});

it('preserves explicit Ollama IDs and adds only individually reviewed settings with visible context estimates', async () => {
  await click('Ollama');
  fill(field('url'), ollamaUrl);
  fill(field('models'), 'DEMO');
  fill(field('context'), '2048');
  discover.mockResolvedValueOnce(ollamaPreview());
  expect(lookups()).toEqual([]);
  await click('Find models');
  expect(option(0).checked).toBe(true);
  expect(option(0).disabled).toBe(true);
  expect(button('Review entered IDs')).toBeUndefined();
  act(() => option(1).click());
  await click('Add selected');
  expect(field('models').value).toBe('DEMO\ndev/tiny:7b');
  expect(setting(0).checked).toBe(false);
  expect(setting(1)).toBeUndefined();
  expect(host.querySelector('.gateway-review')?.textContent).toContain('Context is estimated');
  act(() => setting(0).click());
  await click('Continue to workspace');
  expect(host.querySelector('.gateway-summary')?.textContent).toContain('Active limits may vary');
  expect(calls('complete_setup')).toEqual([]);
  await click('Start');
  expect(calls('complete_setup')[0].customProvider).toEqual({
    id: 'my-gateway', baseUrl: ollamaUrl, apiKey: null, modelIds: ['DEMO', 'dev/tiny:7b'], contextWindow: 2048,
    modelSettings: [{ id: 'dev/tiny:7b', contextWindow: 8192, tools: false, vision: true }],
  });
  expect(lookups()).toHaveLength(1);
});

it('drops canceled and stale Ollama results across origin and list changes and never accepts another list type', async () => {
  fill(field('url'), ollamaUrl);
  await click('Ollama');
  for (const action of ['stop', 'change', 'format']) {
    let release!: (result: DiscoveryPreview) => void;
    discover.mockImplementationOnce(() => new Promise((resolve) => { release = resolve; }));
    await click('Find models');
    if (action === 'stop') await click('Stop waiting');
    else if (action === 'change') {
      fill(field('url'), url);
      expect(button('Find models').disabled).toBe(true);
      fill(field('url'), ollamaUrl);
    } else {
      await click('LM Studio');
      await click('Ollama');
    }
    await act(async () => release(ollamaPreview()));
    expect(option(0)).toBeUndefined();
  }
  discover.mockResolvedValueOnce(localPreview());
  await click('Find models');
  expect(option(0)).toBeUndefined();
  expect(host.querySelector('[role=alert]')?.textContent).toContain('Ollama');
  expect(lookups()).toHaveLength(4);
  expect(calls('complete_setup')).toEqual([]);
});

function localPreview(): DiscoveryPreview {
  const result = preview('lmstudio', 2, 'local');
  for (const row of result.models) Object.assign(row, {
    upstream: null, maxOutput: null, tools: false, vision: true, contextWindow: 8192,
    reasoning: null, inputCostPerMtok: null, outputCostPerMtok: null,
  });
  return result;
}

it('requests LM Studio only on direct activation, then requires separate capability review and setup consent', async () => {
  await click('LM Studio');
  expect(button('Find models').disabled).toBe(true);
  expect(host.querySelector('#gateway-hint')?.textContent).toContain('http://localhost:1234/v1');
  await click('Find models');
  expect(lookups()).toEqual([]);
  fill(field('url'), studioUrl);
  fill(field('context'), '4096');
  expect(host.querySelector('#gateway-hint')?.textContent).toContain('without a key');
  expect(host.querySelector('#gateway-hint')?.textContent).toContain('/api/v1/models');
  for (const init of [{ repeat: true }, { isComposing: true }, { keyCode: 229 }]) {
    const held = new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true, ...init });
    act(() => { button('Find models').dispatchEvent(held); });
    expect(held.defaultPrevented).toBe(true);
  }
  expect(lookups()).toEqual([]);
  discover.mockResolvedValueOnce(localPreview());
  await click('Find models');
  expect(lookups()).toEqual([{ baseUrl: studioUrl, format: 'lmstudio', apiKey: null }]);
  expect(host.querySelector('.gateway-selection')?.textContent).toContain('LM Studio local model list');
  expect(field('models').value).toBe('');
  act(() => option(1).click());
  act(() => option(0).click());
  await click('Add selected');
  expect(field('models').value).toBe('local/1\nlocal/0');
  expect(setting(0).checked).toBe(false);
  expect(setting(1).checked).toBe(false);
  expect(field('context').value).toBe('4096');
  expect(setting(0).parentElement?.textContent).toContain('chat only');
  expect(setting(0).parentElement?.textContent).toContain('images');
  act(() => setting(1).click());
  await click('Continue to workspace');
  expect(host.querySelector('.onboarding-summary-model')?.textContent).toContain((4096).toLocaleString());
  expect(calls('complete_setup')).toEqual([]);
  await click('Custom provider');
  expect(button('LM Studio').getAttribute('aria-pressed')).toBe('true');
  expect(setting(0).checked).toBe(false);
  expect(setting(1).checked).toBe(true);
  await click('Continue to workspace');
  await click('Start');
  expect(calls('complete_setup')[0].customProvider).toEqual({
    id: 'my-gateway', baseUrl: studioUrl.slice(0, -1), apiKey: null, modelIds: ['local/1', 'local/0'],
    contextWindow: 4096, modelSettings: [{ id: 'local/0', contextWindow: 8192, tools: false, vision: true }],
  });
  expect(lookups()).toHaveLength(1);
});

it('rejects silent LM Studio fallbacks, late results and reflected errors without leaking a typed key or activating', async () => {
  await click('LM Studio');
  fill(field('url'), studioUrl);
  fill(field('key'), placeholder);
  const complete: Array<() => void> = [];
  const delay = () => discover.mockImplementationOnce(() => new Promise((resolve) => {
    complete.push(() => resolve(localPreview()));
  }));
  delay();
  await click('Find models');
  expect(lookups()[0]).toEqual({ baseUrl: studioUrl, format: 'lmstudio', apiKey: placeholder });
  await click('Stop waiting');
  delay();
  await click('Find models');
  await click('OpenAI-compatible');
  await click('LM Studio');
  delay();
  await click('Find models');
  fill(field('url'), url);
  expect(field('key').value).toBe('');
  expect(button('Find models').disabled).toBe(true);
  fill(field('url'), studioUrl);
  for (const resume of complete) await act(async () => resume());
  expect(option(0)).toBeUndefined();
  expect(lookups()).toHaveLength(3);
  await click('Find models');
  expect(option(0)).toBeUndefined();
  expect(host.querySelector('[role=alert]')?.textContent).toContain('LM Studio');
  discover.mockRejectedValueOnce('unsafe ' + placeholder);
  await click('Find models');
  expect(lookups().at(-1)?.apiKey).toBeNull();
  expect(host.textContent).not.toContain(placeholder);
  expect(host.textContent).not.toContain('unsafe');
  expect(calls('complete_setup')).toEqual([]);
  expect(JSON.stringify(localStorage)).not.toContain(placeholder);
});

it('retains LM Studio selection with manual IDs across Back and drops it when the setup owner changes', async () => {
  await click('LM Studio');
  fill(field('url'), studioUrl);
  fill(field('models'), 'manual');
  await click('Continue to workspace');
  await click('Custom provider');
  expect(button('LM Studio').getAttribute('aria-pressed')).toBe('true');
  expect(lookups()).toEqual([]);
  await render('/another/project');
  open();
  expect(button('OpenAI-compatible').getAttribute('aria-pressed')).toBe('true');
  expect(field('models').value).toBe('');
  expect(calls('complete_setup')).toEqual([]);
});

async function reviewPair() {
  const result = preview('model_info', 3);
  Object.assign(result.models[0], {
    id: '~Team/x:free', contextWindow: 65_536, maxOutput: 8_192, tools: false,
    pdf: true, reasoning: null, efforts: ['high', 'max', 'persistent', 'high'],
  });
  Object.assign(result.models[1], {
    id: '@Team/other', contextWindow: null, maxOutput: 65_536, vision: true, pdf: false, efforts: ['high'],
  });
  discover.mockResolvedValueOnce(result);
  await click('LiteLLM');
  await click('Find models');
  act(() => option(0).click());
  act(() => option(1).click());
  await click('Add selected');
  expect(setting(0).checked).toBe(false);
  expect(setting(1).checked).toBe(false);
  expect(setting(2)).toBeUndefined();
}

it('requires separate review for valid input limits and leaves a small total available through manual entry only', async () => {
  const result = preview();
  Object.assign(result.models[0], { contextWindow: 512, maxInput: 256 });
  Object.assign(result.models[1], { contextWindow: 8192, maxInput: 511 });
  Object.assign(result.models[2], { contextWindow: null, maxInput: 0xffff_ffff });
  Object.assign(result.models[3], { contextWindow: 2048, maxInput: 5000 });
  fill(field('context'), '4096');
  discover.mockResolvedValueOnce(result);
  await click('Find models');
  expect(option(0).disabled).toBe(true);
  expect(option(0).parentElement?.textContent).toContain('512 context');
  expect(option(0).parentElement?.textContent).toContain('manually');
  act(() => { for (let index = 0; index < 4; index++) option(index).click(); });
  await click('Add selected');
  expect(field('models').value).toBe('Proxy/1\nProxy/2\nProxy/3');
  expect(setting(0).checked).toBe(false);
  expect(setting(0).parentElement?.textContent).toContain('511 input');
  expect(setting(1).parentElement?.textContent).toContain((4096).toLocaleString() + ' input');
  expect(setting(2).parentElement?.textContent).toContain((2048).toLocaleString() + ' input');
  await click('Use all 3');
  fill(field('context'), '3072');
  expect(setting(0).checked).toBe(false);
  expect(setting(1).parentElement?.textContent).toContain((3072).toLocaleString() + ' default context');
  fill(field('models'), field('models').value + '\nProxy/0');
  expect(setting(3)).toBeUndefined();
  act(() => setting(0).click());
  act(() => setting(1).click());
  await click('Continue to workspace');
  expect(host.querySelector('.onboarding-summary-model')?.textContent).toContain('511 input');
  const summary = host.querySelector('.gateway-summary')!.textContent!;
  expect(summary).toContain((3072).toLocaleString() + ' input');
  expect(summary).toContain((0xffff_ffff).toLocaleString() + ' reported');
  expect(summary).not.toContain('Proxy/3');
  expect(calls('complete_setup')).toEqual([]);
  await click('Start');
  expect(calls('complete_setup')[0].customProvider).toEqual({
    id: 'my-gateway', baseUrl: url, apiKey: null, contextWindow: 3072,
    modelIds: ['Proxy/1', 'Proxy/2', 'Proxy/3', 'Proxy/0'],
    modelSettings: [
      { id: 'Proxy/1', contextWindow: 8192, maxInput: 511, maxOutput: 1000, tools: true, vision: false, reasoning: false },
      { id: 'Proxy/2', maxInput: 0xffff_ffff, maxOutput: 1000, tools: true, vision: false, reasoning: false },
    ],
  });
});

it('retires reviewed input limits after a changed endpoint even if the original URL is restored', async () => {
  const result = preview('models', 1);
  result.models[0].maxInput = 511;
  discover.mockResolvedValueOnce(result);
  await click('Find models');
  act(() => option(0).click());
  await click('Add selected');
  act(() => setting(0).click());
  fill(field('url'), 'https://other.test/v1');
  fill(field('url'), url);
  expect(setting(0)).toBeUndefined();
  await click('Continue to workspace');
  expect(host.textContent).not.toContain('511 input');
  await click('Start');
  expect(calls('complete_setup')[0].customProvider).not.toHaveProperty('modelSettings');
  expect(lookups()).toHaveLength(1);
});

it('distinguishes a chat-only setup model from an older model with no tool information', async () => {
  const original = info.providers[0];
  const first = original.models[0];
  invoke.mockResolvedValueOnce({ ...info, providers: [{ ...original, models: [
    { ...first, supports_tools: false }, { ...first, id: 'legacy', label: 'Legacy' },
  ] }] });
  await render('/updated-project');
  await act(async () => host.querySelector<HTMLButtonElement>('.provider-row')!.click());
  expect(host.querySelector('[data-model="built-in"]')?.textContent).toContain('Chat only');
  expect(host.querySelector('[data-model="legacy"]')?.textContent).not.toContain('Chat only');
  expect(lookups()).toEqual([]);
  expect(calls('complete_setup')).toEqual([]);
});

it('reviews exact aliases including chat-only and PDF fees, then saves only checked safe evidence', async () => {
  expect(host.querySelector('#onboarding-custom-models-hint')?.textContent).toContain('first becomes your global default model');
  fill(field('key'), placeholder);
  fill(field('context'), '4096');
  await reviewPair();
  const text = host.querySelector('.gateway-review')!.textContent!;
  expect(text).toContain('LiteLLM model info');
  expect(text).toContain('chat only');
  expect(text).toContain('effort high, max');
  expect(text).toContain('processing PDFs on every request');
  expect(text).not.toContain('vendor/');
  expect(text).not.toContain('persistent');
  setting(0).focus();
  const enter = new KeyboardEvent('keydown', { key: 'Enter', cancelable: true, bubbles: true });
  act(() => { setting(0).dispatchEvent(enter); });
  expect(enter.defaultPrevented).toBe(true);
  expect(document.activeElement).toBe(setting(0));
  expect(setting(0).checked).toBe(true);
  expect(setting(1).checked).toBe(false);
  await click('Continue to workspace');
  expect(host.querySelector('.onboarding-summary-model')?.textContent).toBe(
    '~Team/x:free · ' + (65536).toLocaleString() + ' context · Chat only',
  );
  expect(host.querySelector('.gateway-summary')?.textContent).toContain('1 model');
  expect(host.querySelector('.gateway-summary')?.textContent).toContain('processing PDFs');
  expect(host.textContent).not.toContain('@Team/other');
  expect(host.textContent).not.toContain(placeholder);
  await click('Custom provider');
  expect(setting(0).checked).toBe(true);
  expect(button('LiteLLM').getAttribute('aria-pressed')).toBe('true');
  await click('Use all 2');
  expect(setting(1).checked).toBe(true);
  await click('Continue to workspace');
  const scope = host.querySelector('#onboarding-default-scope')!;
  expect(scope.textContent).toContain('global default for new chats');
  expect(scope.textContent).toContain('Project settings can override it');
  expect(button('Start').getAttribute('aria-describedby')).toBe(scope.id);
  expect(calls('complete_setup')).toEqual([]);
  await click('Start');
  expect(lookups()).toHaveLength(1);
  expect(calls('complete_setup')).toEqual([{
    provider: 'my-gateway', model: '~Team/x:free', apiKey: placeholder, workspace: '/selected/project',
    customProvider: {
      id: 'my-gateway', baseUrl: url, apiKey: placeholder,
      modelIds: ['~Team/x:free', '@Team/other'], contextWindow: 4096,
      modelSettings: [
        { id: '~Team/x:free', contextWindow: 65536, maxOutput: 8192, tools: false,
          vision: false, pdf: true, efforts: ['high', 'max'] },
        { id: '@Team/other', tools: true, vision: true, pdf: false, reasoning: false },
      ],
    },
  }]);
  expect(localStorage.length).toBe(0);
  expect(sessionStorage.length).toBe(0);
});

it('resets choices on edits, displays the first model’s real context and preserves a manual default', async () => {
  await reviewPair();
  await click('Use all 2');
  fill(field('context'), '64000');
  expect(setting(0).checked).toBe(false);
  expect(setting(1).checked).toBe(false);
  expect(setting(1).parentElement?.textContent).not.toContain('output');
  fill(field('context'), '65536');
  expect(setting(1).parentElement?.textContent).toContain('output');
  await click('Use all 2');
  fill(field('models'), 'manual-first, @Team/other, ~Team/x:free');
  expect(setting(0).parentElement?.textContent).toContain('@Team/other');
  expect(setting(0).checked).toBe(false);
  expect(setting(1).checked).toBe(false);
  act(() => setting(0).click());
  await click('Continue to workspace');
  expect(host.querySelector('.onboarding-summary-model')?.textContent).toBe(
    'manual-first · ' + (65536).toLocaleString() + ' context · Custom',
  );
  expect(host.querySelector('.gateway-summary')?.textContent).toContain('@Team/other');
  expect(host.querySelector('.gateway-pdf-notice')).toBeNull();
  await click('Start');
  expect(calls('complete_setup')[0].customProvider.modelSettings).toEqual([
    { id: '@Team/other', maxOutput: 65536, tools: true, vision: true, pdf: false, reasoning: false },
  ]);
});

it('can recover a review after a new lookup without adopting manual aliases or rechecking prior choices', async () => {
  fill(field('models'), 'manual, proxy/1');
  await reviewPair();
  await click('Use all 2');
  const changed = preview('model_info', 3);
  changed.models[0].id = '@Team/other';
  changed.models[0].contextWindow = 3333;
  discover.mockResolvedValueOnce(changed);
  await click('Find models');
  expect(setting(0)).toBeUndefined();
  await click('Review entered IDs');
  expect(field('models').value).toBe('manual, proxy/1\n~Team/x:free\n@Team/other');
  expect(setting(0).checked).toBe(false);
  expect(setting(0).parentElement?.textContent).toContain('@Team/other');
  expect(setting(1)).toBeUndefined();
  act(() => setting(0).click());
  await click('Continue to workspace');
  await click('Start');
  expect(calls('complete_setup')[0].customProvider.modelSettings).toEqual([
    { id: '@Team/other', tools: true, reasoning: false, vision: false, maxOutput: 1000, contextWindow: 3333 },
  ]);
  expect(lookups()).toHaveLength(2);
});

it('clears a reviewed form while a changed project is still resolving', async () => {
  fill(field('key'), placeholder);
  await reviewPair();
  await click('Use all 2');
  let loaded!: (value: SetupInfo) => void;
  invoke.mockReturnValueOnce(new Promise<SetupInfo>((resolve) => { loaded = resolve; }));
  await render('/other');
  expect(field('key')).toBeNull();
  expect(setting(0)).toBeUndefined();
  expect(button('Continue to workspace')).toBeUndefined();
  expect(host.querySelector('.onboarding-loading')).not.toBeNull();
  await act(async () => loaded({ ...info, workspace_path: '/other' }));
  open();
  expect(field('key').value).toBe('');
  expect(field('models').value).toBe('');
  expect(setting(0)).toBeUndefined();
  expect(calls('complete_setup')).toEqual([]);
});

it('opts out before saving and omits modelSettings entirely', async () => {
  await reviewPair();
  await click('Use all 2');
  await click('Clear all');
  await click('Continue to workspace');
  expect(host.querySelector('.gateway-summary')).toBeNull();
  expect(host.querySelector('.onboarding-summary-model')?.textContent).toContain((128000).toLocaleString());
  await click('Start');
  expect(calls('complete_setup')[0].customProvider).not.toHaveProperty('modelSettings');
  expect(lookups()).toHaveLength(1);
});

it.each(['key', 'url', 'id', 'format', 'lookup', 'back', 'retype'])(
  'never transfers a reviewed choice after a %s change',
  async (kind) => {
    await reviewPair();
    await click('Use all 2');
    if (kind === 'format') await click('OpenAI-compatible');
    else if (kind === 'lookup') {
      discover.mockResolvedValueOnce(preview('model_info'));
      await click('Find models');
      await click('Close list');
    } else if (kind === 'back') {
      await click('Providers');
      open();
    } else {
      const input = field(kind === 'retype' ? 'models' : kind);
      const original = input.value;
      fill(input, kind === 'url' ? 'https://other.test' : 'other');
      fill(input, original);
    }
    expect(host.querySelector('.gateway-review')).toBeNull();
    expect(field('models').value).toBe('~Team/x:free\n@Team/other');
    await click('Continue to workspace');
    await click('Start');
    expect(calls('complete_setup')[0].customProvider).not.toHaveProperty('modelSettings');
    expect(lookups()).toHaveLength(kind === 'lookup' ? 2 : 1);
  },
);

it('does not contact a provider automatically or use existing provider keys during anonymous discovery', async () => {
  fill(field('models'), 'manual');
  await click('LiteLLM');
  await click('OpenAI-compatible');
  expect(lookups()).toEqual([]);
  expect(host.querySelector('#gateway-hint')?.textContent).toContain('without a key');
  fill(field('url'), 'http://other.test/v1');
  expect(button('Find models').disabled).toBe(true);
  fill(field('url'), url);
  await click('Find models');
  expect(lookups()).toEqual([{ baseUrl: url, format: 'openai', apiKey: null }]);
  expect(option(0).checked).toBe(false);
  expect(field('models').value).toBe('manual');
  await click('Close list');
  expect(option(0)).toBeUndefined();
  expect(calls('complete_setup')).toEqual([]);
});

it('adds selected aliases in pick order and saves only the exact edited list and manual settings', async () => {
  fill(field('models'), 'manual, Proxy/0');
  fill(field('key'), ' ' + placeholder + ' ');
  fill(field('context'), '65536');
  discover.mockResolvedValueOnce(preview('model_info'));
  await click('LiteLLM');
  expect(host.querySelector('#gateway-hint')?.textContent).toContain('sends the key');
  await click('Find models');
  expect(lookups()).toEqual([{ baseUrl: url, format: 'litellm', apiKey: placeholder }]);
  expect(option(0).checked).toBe(true);
  expect(option(0).disabled).toBe(true);
  act(() => option(3).click());
  act(() => option(1).click());
  expect(field('models').value).toBe('manual, Proxy/0');
  expect(host.textContent).not.toContain(placeholder);
  await click('Add selected');
  expect(document.activeElement).toBe(field('models'));
  expect(field('models').value).toBe('manual, Proxy/0\nProxy/3\nProxy/1');
  expect(option(0)).toBeUndefined();
  fill(field('models'), field('models').value + '\nmanual-later');
  await click('Continue to workspace');
  expect(calls('complete_setup')).toEqual([]);
  expect(host.textContent).not.toContain(placeholder);
  await click('Start');
  expect(onReady).toHaveBeenCalledOnce();
  expect(calls('complete_setup')).toEqual([{
    provider: 'my-gateway', model: 'manual', workspace: '/selected/project', apiKey: placeholder,
    customProvider: {
      id: 'my-gateway', baseUrl: url, apiKey: placeholder,
      modelIds: ['manual', 'Proxy/0', 'Proxy/3', 'Proxy/1', 'manual-later'], contextWindow: 65536,
    },
  }]);
});

it('keeps page and filter controls out of form submission, retains picks and caps models at 64', async () => {
  const manual = Array.from({ length: 62 }, (_, i) => 'typed' + i).join(',');
  fill(field('models'), manual);
  discover.mockResolvedValueOnce(preview('models', 4096));
  await click('Find models');
  expect(host.querySelectorAll('.gateway-model')).toHaveLength(30);
  await click('Next');
  act(() => option(0).click());
  const query = host.querySelector<HTMLInputElement>('.gateway-selection input[type=search]')!;
  fill(query, 'alias-4095 pro');
  expect(host.querySelectorAll('.gateway-model')).toHaveLength(1);
  const enter = new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true });
  act(() => { query.dispatchEvent(enter); });
  expect(enter.defaultPrevented).toBe(true);
  act(() => option(0).click());
  fill(query, 'missing');
  expect(host.textContent).toContain('No matching models');
  fill(query, '');
  expect(option(0).disabled).toBe(true);
  expect(host.textContent).toContain('Limit of 64 reached');
  await click('Add selected');
  expect(field('models').value).toBe(manual + '\nProxy/30\nProxy/4095');
  expect(calls('complete_setup')).toEqual([]);
});

it('keeps keyboard paging focused and prevents Enter on checkboxes from submitting setup', async () => {
  fill(field('models'), 'manual');
  discover.mockResolvedValueOnce(preview('models', 31));
  await click('Find models');
  button('Next').focus();
  await click('Next');
  expect(document.activeElement).toBe(button('Next'));
  expect(button('Next').getAttribute('aria-disabled')).toBe('true');
  await click('Next');
  expect(option(0)).toBeDefined();
  option(0).focus();
  const enter = new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true });
  act(() => { option(0).dispatchEvent(enter); });
  expect(enter.defaultPrevented).toBe(true);
  expect(option(0).checked).toBe(true);
  expect(field('models').value).toBe('manual');
  expect(calls('complete_setup')).toEqual([]);
  await click('Clear selection');
  expect(document.activeElement).toBe(host.querySelector('.gateway-selection input[type=search]'));
  await click('Previous');
  expect(button('Previous').getAttribute('aria-disabled')).toBe('true');
  expect(host.querySelectorAll('.gateway-model')).toHaveLength(30);
});

it('does not display a typed key reflected by a failed setup after selecting a model', async () => {
  fill(field('key'), placeholder);
  await click('Find models');
  act(() => option(0).click());
  await click('Add selected');
  await click('Continue to workspace');
  invoke.mockRejectedValueOnce(Error('Backend failure near ' + placeholder + ' private-body'));
  await click('Start');
  expect(host.textContent).toContain('Setup failed.');
  expect(host.textContent).not.toContain(placeholder);
  expect(host.textContent).not.toContain('private-body');
  expect(onReady).not.toHaveBeenCalled();
});

it('drops late lookups across A → B → A edits, retry, key replacement, step and project changes', async () => {
  const old = pending();
  await click('Find models');
  fill(field('url'), 'https://other.test');
  fill(field('url'), url);
  await click('Find models');
  await old();
  expect(host.textContent).toContain('Proxy/0');
  expect(host.textContent).not.toContain('old/0');
  fill(field('key'), placeholder);
  expect(option(0)).toBeUndefined();
  const stopped = pending();
  await click('Find models');
  await click('Stop waiting');
  const keyed = pending();
  await click('Find models');
  await stopped();
  expect(button('Stop waiting')).toBeTruthy();
  fill(field('key'), 'new-value');
  fill(field('key'), placeholder);
  await keyed();
  expect(option(0)).toBeUndefined();
  fill(field('url'), 'https://elsewhere.test');
  expect(field('key').value).toBe('');
  expect(host.textContent).toContain('Key cleared');
  const prior = pending();
  await click('Find models');
  expect(lookups().at(-1)?.apiKey).toBeNull();
  await click('Providers');
  open();
  await prior();
  expect(option(0)).toBeUndefined();
  const previousProject = pending();
  await click('Find models');
  await render('/changed');
  open();
  await previousProject();
  expect(option(0)).toBeUndefined();
  expect(calls('complete_setup')).toEqual([]);
});

it('keeps the draft after IPC failure and hides reflected secrets, empty lists and unsupported metadata', async () => {
  fill(field('models'), 'manual');
  fill(field('key'), placeholder);
  const payload = 'https://private.test/' + placeholder;
  discover.mockRejectedValueOnce(Error(payload));
  await click('Find models');
  expect(host.textContent).toContain('Could not list models');
  expect(host.textContent).not.toContain(payload);
  discover.mockResolvedValueOnce(preview('models', 1, placeholder));
  await click('Find models');
  expect(option(0)).toBeUndefined();
  expect(host.textContent).not.toContain(placeholder);
  await click('LiteLLM');
  discover.mockResolvedValueOnce(preview('fallback', 0));
  await click('Find models');
  expect(host.textContent).toContain('basic list');
  expect(host.textContent).toContain('Enter model IDs manually');
  expect(field('models').value).toBe('manual');
  expect(field('key').value).toBe(placeholder);
  expect(localStorage.length).toBe(0);
  expect(sessionStorage.length).toBe(0);
  await click('Providers');
  open();
  expect(field('key').value).toBe('');
});

it('invalidates a preview on every manual edit, keeps the first chosen alias as default and isolates retries', async () => {
  for (const [id, value] of [['models', 'temp'], ['id', 'other'], ['context', '1024'], ['models', '']]) {
    await click('Find models');
    act(() => option(2).click());
    fill(field(id), value);
    expect(option(0)).toBeUndefined();
  }
  await click('Find models');
  act(() => option(2).click());
  await click('Clear selection');
  expect(button('Add selected').disabled).toBe(true);
  act(() => option(1).click());
  act(() => option(0).click());
  expect(host.textContent).toContain('Default Proxy/1');
  await click('Add selected');
  const previousStep = pending();
  await click('Find models');
  await click('Continue to workspace');
  await click('Custom provider');
  await previousStep();
  expect(option(0)).toBeUndefined();
  expect(field('models').value).toBe('Proxy/1\nProxy/0');
  await click('Continue to workspace');
  await click('Start');
  expect(calls('complete_setup')[0].model).toBe('Proxy/1');
});
