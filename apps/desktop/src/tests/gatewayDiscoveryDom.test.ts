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
