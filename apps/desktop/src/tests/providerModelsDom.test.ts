// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { PublicProviderModels } from '../components/ProviderModels';
import type { ProviderModelCandidate, ProviderModelReview, SetupProvider } from '../contract';
import type { ProviderModelControl } from '../lib/providerModels';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const bridge = vi.hoisted(() => ({ invoke: vi.fn(), preview: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke: bridge.invoke }));

const provider: SetupProvider = {
  id: 'vercel', label: 'Gateway', description: '', custom: false, key_source: 'environment', key_required: true,
  key_url: null, key_placeholder: '', env_var: 'GATEWAY_KEY', recommended_model: 'old', public_models: true, models: [],
};
const target = { workspace: '/example', model: 'old', agent: 'build', session_id: null };
const choice: ProviderModelCandidate = {
  id: 'org/alpha', localId: 'vercel/org/alpha', contextWindow: 100000, maxInput: 88000, maxOutput: 8000,
  tools: true, vision: true, pdf: null, reasoning: true, efforts: ['high'], upstream: null,
  inputCostPerMtok: 0.12, outputCostPerMtok: 2,
};
const receipt: ProviderModelReview = {
  review_id: 'aaaaaaaa-0000-0000-0000-000000000002', provider: 'vercel', models: [choice], omitted: 25,
};
const add = vi.fn<ProviderModelControl['add']>();
let root: Root;
let host: HTMLDivElement;
let current: boolean;
let visible: boolean;
const heading = '.provider-models-heading button';
const filter = '[aria-label="Filter public models"]';
const radio = 'input[type=radio]';
const commit = '.provider-candidate-review button';
const node = (selector: string) => host.querySelector<HTMLInputElement>(selector)!;
const cancel = () => bridge.invoke.mock.calls.filter(([name]) => name === 'cancel_provider_models');
const click = async (selector: string) => act(async () => { node(selector).click(); });
async function render(active = true, locked = false, row = provider) {
  await act(async () => root.render(createElement(PublicProviderModels, {
    provider: row, active, visible: () => visible, activate: vi.fn(),
    control: { target, locked, pending: null, models: [], current: () => current, add },
  })));
}
async function input(text: string) {
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(node(filter), text);
    node(filter).dispatchEvent(new Event('input', { bubbles: true }));
  });
}
function key(selector: string, name: string, init?: KeyboardEventInit) {
  const event = new KeyboardEvent('keydown', { key: name, bubbles: true, cancelable: true, ...init });
  act(() => { node(selector).dispatchEvent(event); });
  return event.defaultPrevented;
}

beforeEach(async () => {
  current = visible = true;
  add.mockReset().mockResolvedValue('saved');
  bridge.preview.mockReset().mockResolvedValue(receipt);
  bridge.invoke.mockReset().mockImplementation(async name => {
    if (name === 'preview_provider_models') return bridge.preview();
    if (name !== 'cancel_provider_models') throw Error('Unexpected request');
  });
  host = document.body.appendChild(document.createElement('div'));
  root = createRoot(host);
  await render();
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.useRealTimers();
  vi.restoreAllMocks();
});

it('explains the anonymous lookup before requesting and keeps paging, filtering and keyboard review read-only', async () => {
  expect(host.textContent).toContain('https://ai-gateway.vercel.sh');
  expect(host.textContent).toContain('without sending a key');
  expect(host.textContent).toContain('Your account may have access to fewer models');
  expect(bridge.invoke).not.toHaveBeenCalled();
  const models = Array.from({ length: 31 }, (_, n) => ({ ...choice, id: 'org/m' + n, localId: 'org/m' + n }));
  bridge.preview.mockResolvedValueOnce({ ...receipt, models: [...models, choice] });
  await click(heading);
  expect(bridge.invoke.mock.calls).toEqual([['preview_provider_models', { provider: 'vercel', target }]]);
  expect(host.querySelectorAll(radio)).toHaveLength(30);
  expect(host.textContent).toContain('25 omitted');
  await click(radio);
  expect(node(commit)).toBeTruthy();
  await click('.provider-candidate-pages button:last-child');
  expect(node(commit)).toBeNull();
  expect(host.querySelectorAll(radio)).toHaveLength(2);
  expect(host.textContent).toContain('31–32 of 32');
  await click('.provider-candidate-pages button:last-child');
  expect(host.textContent).toContain('31–32 of 32');
  await click('.provider-candidate-pages button:first-child');
  expect(host.textContent).toContain('1–30 of 32');
  await input('no match');
  expect(host.textContent).toContain('No matching models');
  await input('VERcel ALPha');
  node(filter).focus();
  expect(key(filter, 'ArrowDown', { isComposing: true })).toBe(false);
  expect(document.activeElement).toBe(node(filter));
  expect(key(filter, 'ArrowDown')).toBe(true);
  expect(document.activeElement).toBe(node(radio));
  expect(node(commit)).toBeNull();
  expect(key(radio, 'Enter')).toBe(true);
  const review = node('.provider-candidate-review').textContent;
  for (const text of ['org/alpha', 'Local ID vercel/org/alpha', '100,000 context', '88,000 input', '8,000 output',
    'tools', 'images', 'PDF support unknown', 'effort high', '$0.12 input · $2 output']) expect(review).toContain(text);
  for (const init of [{ repeat: true }, { ctrlKey: true }, { keyCode: 229 }, { isComposing: true }]) {
    expect(key(commit, 'Enter', init)).toBe(true);
  }
  await input('org');
  expect(node(commit)).toBeNull();
  expect(key(filter, 'Escape', { isComposing: true })).toBe(false);
  expect(key(filter, 'Escape')).toBe(true);
  expect(document.activeElement).toBe(node(heading));
  expect(cancel()).toEqual([['cancel_provider_models', { reviewId: receipt.review_id }]]);
  expect(add).not.toHaveBeenCalled();
});

it('consumes one immutable receipt after explicit Add and keeps unknown pricing honest', async () => {
  const row = { ...choice, inputCostPerMtok: null, outputCostPerMtok: null };
  bridge.preview.mockResolvedValueOnce({ ...receipt, models: [row] });
  await click(heading);
  await click(radio);
  expect(host.textContent).toContain('Base rates unknown');
  expect(host.textContent).not.toContain('Free');
  row.id = 'other';
  expect(add).not.toHaveBeenCalled();
  const button = node(commit);
  button.focus();
  await act(async () => { button.click(); button.click(); });
  expect(add).toHaveBeenCalledTimes(1);
  const [route, review, picked] = add.mock.calls[0];
  expect(route).toBe(provider);
  expect(review.review_id).toBe(receipt.review_id);
  expect(review.models[0]).toBe(picked);
  expect(picked.id).toBe(choice.id);
  expect(host.textContent).toContain('Added vercel/org/alpha');
  expect(document.activeElement).toBe(node(heading));
  expect(cancel()).toHaveLength(0);
});

it('discards late responses after Stop waiting and never confuses them with a retry', async () => {
  let finish!: (value: ProviderModelReview) => void;
  bridge.preview.mockReturnValueOnce(new Promise<ProviderModelReview>(resolve => { finish = resolve; }));
  await click(heading);
  expect(node(heading).textContent).toContain('Stop waiting');
  await click(heading);
  await click(heading);
  const old = 'aaaaaaaa-0000-0000-0000-000000000001';
  await act(async () => finish({ ...receipt, review_id: old, models: [] }));
  expect(cancel()).toEqual([['cancel_provider_models', { reviewId: old }]]);
  expect(node(radio)).toBeTruthy();
  await render(false);
  expect(cancel().at(-1)).toEqual(['cancel_provider_models', { reviewId: receipt.review_id }]);
  expect(node(radio)).toBeNull();
  expect(add).not.toHaveBeenCalled();
});

it('retires receipts on timeout, visibility loss, owner or search changes, busy and unmount', async () => {
  vi.useFakeTimers();
  await click(heading);
  await click(radio);
  act(() => { vi.advanceTimersByTime(299999); });
  expect(node(commit)).toBeTruthy();
  act(() => { vi.advanceTimersByTime(1); });
  expect(node(commit)).toBeNull();
  expect(host.textContent).toContain('expired');
  await click(heading);
  const hidden = vi.spyOn(document, 'hidden', 'get').mockReturnValue(true);
  act(() => { document.dispatchEvent(new Event('visibilitychange')); });
  expect(node(radio)).toBeNull();
  hidden.mockRestore();
  await click(heading);
  await click(radio);
  current = false;
  await click(commit);
  current = true;
  expect(node(commit)).toBeNull();
  await click(heading);
  visible = false;
  await render();
  expect(node(radio)).toBeNull();
  visible = true;
  await click(heading);
  await render(true, true);
  expect(node(heading).disabled).toBe(true);
  await render();
  await click(heading);
  await render(true, false, { ...provider });
  expect(node(radio)).toBeNull();
  await click(heading);
  act(() => root.render(null));
  expect(cancel()).toHaveLength(7);
  expect(add).not.toHaveBeenCalled();
});

it('never reflects untrusted errors, inconsistent IDs or unusable candidates and permits another lookup', async () => {
  bridge.preview.mockRejectedValueOnce(Error('private detail'))
    .mockResolvedValueOnce({ ...receipt, models: [{ ...choice, id: 'private detail' }] })
    .mockResolvedValueOnce({ ...receipt, models: [] });
  for (const note of ['Could not load', 'Could not verify', 'No additional']) {
    await click(heading);
    expect(host.textContent).toContain(note);
    expect(host.textContent).not.toContain('private detail');
    expect(node(radio)).toBeNull();
  }
  expect(cancel()).toHaveLength(2);
  await click(heading);
  expect(node(radio)).toBeTruthy();
  expect(add).not.toHaveBeenCalled();
});

const follow = '[role=status] + button';
it('only hands a verified visible addition to the picker on deliberate activation in the same mounted panel', async () => {
  const show = vi.fn();
  add.mockResolvedValueOnce({ id: choice.localId, provider: provider.id, hidden: false, current: () => true, show });
  await click(heading);
  await click(radio);
  await click(commit);
  expect(node(follow).textContent).toBe('Show in model picker');
  expect(show).not.toHaveBeenCalled();
  expect(key(follow, 'Enter', { isComposing: true })).toBe(true);
  expect(key(follow, 'Enter', { repeat: true })).toBe(true);
  visible = false;
  await click(follow);
  visible = true;
  current = false;
  await click(follow);
  current = true;
  host.setAttribute('inert', '');
  await click(follow);
  host.removeAttribute('inert');
  expect(show).not.toHaveBeenCalled();
  await click(follow);
  expect(show).toHaveBeenCalledTimes(1);
  await render(false);
  expect(node(follow)).toBeNull();
  expect(cancel()).toHaveLength(0);
});

it('declines an unverified provider, local ID, or expired handoff and drops the action when the window hides', async () => {
  const show = vi.fn();
  const destination = { id: choice.localId, provider: provider.id, hidden: false, current: () => true, show };
  for (const mismatch of [{ id: choice.id }, { provider: 'other' }, { current: () => false }]) {
    add.mockResolvedValueOnce({ ...destination, ...mismatch });
    await click(heading);
    await click(radio);
    await click(commit);
    expect(node(follow)).toBeNull();
    expect(host.textContent).not.toContain('Added ');
  }
  add.mockResolvedValueOnce(destination);
  await click(heading);
  await click(radio);
  await click(commit);
  expect(node(follow)).toBeTruthy();
  vi.spyOn(document, 'hidden', 'get').mockReturnValue(true);
  act(() => { document.dispatchEvent(new Event('visibilitychange')); });
  expect(node(follow)).toBeNull();
  expect(show).not.toHaveBeenCalled();
  expect(cancel()).toHaveLength(0);
});

it('reviews a moving alias with the local selector, route caveat and separate reply ceiling', async () => {
  const row = { ...provider, id: 'openrouter', label: 'OpenRouter', env_var: 'OPENROUTER_API_KEY' };
  const id = '~org/model-latest';
  const candidate = { ...choice, id, localId: 'openrouter/' + id, contextWindow: 2_000_000, maxOutput: 1_800_000 };
  bridge.preview.mockResolvedValueOnce({ ...receipt, provider: row.id, models: [candidate] });
  await render(true, false, row);
  await click(heading);
  await click(radio);
  expect(host.textContent).toContain(candidate.localId);
  expect(host.textContent).toContain('rolling alias');
  expect(host.textContent).toContain('256,000');
  expect(add).not.toHaveBeenCalled();
});
