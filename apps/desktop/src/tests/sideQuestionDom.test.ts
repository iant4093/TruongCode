// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { SideQuestionDialog } from '../components/SideQuestionDialog';
import type { AsidePreview } from '../contract';
import { asideTarget, type SideQuestion } from '../lib/sideQuestion';
import { stateFromSnapshot } from '../lib/workbench';
import { snapshot } from './fixtures';

const host = vi.hoisted(() => ({
  prepare: vi.fn(), ask: vi.fn(), cancel: vi.fn(), copy: vi.fn(), close: vi.fn(),
}));
vi.mock('../contract', async (original) => ({
  ...await original<typeof import('../contract')>(),
  prepareAside: host.prepare, askAside: host.ask, cancelAside: host.cancel,
}));
vi.mock('../lib/clipboard', () => ({ copyToClipboard: host.copy }));

const target = asideTarget(stateFromSnapshot(snapshot()))!;
const question = 'explain \n</pre><a href="https://example.invalid">this</a>';
const session: SideQuestion = { question, target, anchor: null, generation: 1, tab: null };
const answer = 'Example <img src="https://example.invalid">\n[a](file:///tmp/file)';
const review = (include = false): AsidePreview => ({
  review_id: crypto.randomUUID(), session_id: target.chat.session_id, model: target.chat.model,
  provider: target.provider, output_limit: 512, input_cost_per_mtok: 1, output_cost_per_mtok: 2,
  excerpts: include ? 1 : 0,
  body: 'Side question: ' + JSON.stringify(question) +
    (include ? '\n\nVisible chat excerpts, oldest first:\nuser: "safe text"' : ''),
});

let root: Root;
let panel: HTMLDivElement;
let current = true;

const button = (name: string) => {
  const result = Array.from(panel.querySelectorAll('button')).find((item) =>
    item.textContent === name || item.getAttribute('aria-label') === name);
  if (!result) throw new Error('Missing button ' + name);
  return result;
};
const click = (name: string) => act(async () => button(name).click());
const phase = () => panel.querySelector<HTMLElement>('[role=dialog]')?.dataset.aside;
const escape = () => act(async () => {
  window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', cancelable: true }));
});
const body = () => panel.querySelector<HTMLDivElement>('.aside-body')!;

beforeEach(async () => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  current = true;
  host.prepare.mockReset().mockImplementation(async () => review());
  host.ask.mockReset().mockResolvedValue(answer);
  host.copy.mockReset().mockResolvedValue(true);
  host.cancel.mockReset().mockResolvedValue(true);
  host.close.mockReset();
  panel = document.createElement('div');
  document.body.append(panel);
  root = createRoot(panel);
  await act(async () => root.render(createElement(SideQuestionDialog, {
    session, current: () => current, onClose: host.close,
  })));
});
afterEach(() => {
  act(() => root.unmount());
  panel.remove();
  vi.unstubAllGlobals();
});

it('shows the same unrounded token rates as the model picker before approval', async () => {
  host.prepare.mockResolvedValueOnce({ ...review(),
    input_cost_per_mtok: 1e-12, output_cost_per_mtok: 0.1234567890123456 });
  await click('Review request');
  expect(phase()).toBe('review');
  expect(body().textContent).toContain('$0.000000000001 input · $0.1234567890123456 output');
  expect(body().textContent).toContain('Provider charges may vary');
  expect(host.ask).not.toHaveBeenCalled();
});

it('needs two deliberate actions, sends once, renders inert text and reviews again on retry', async () => {
  const preview = review();
  host.prepare.mockResolvedValueOnce(preview);
  expect(phase()).toBe('edit');
  expect(document.activeElement).toBe(panel.querySelector('textarea'));
  expect(panel.querySelector('input')?.checked).toBe(false);
  expect(host.prepare).not.toHaveBeenCalled();
  await click('Review request');
  expect(phase()).toBe('review');
  expect(host.prepare).toHaveBeenCalledWith(expect.any(String), target, question, false);
  expect(panel.querySelector('pre')?.textContent).toBe(preview.body);
  expect(panel.querySelector('a')).toBeNull();
  expect(panel.textContent).toContain(preview.provider + ' · ' + preview.model);
  expect(panel.textContent).toContain('$1 input · $2 output');
  expect(document.activeElement).toBe(body());
  expect(host.ask).not.toHaveBeenCalled();
  const request = host.prepare.mock.calls[0][0];
  await act(async () => {
    button('Ask once').click();
    button('Ask once').click();
  });
  expect(host.ask).toHaveBeenCalledExactlyOnceWith(request, preview.review_id);
  expect(phase()).toBe('answer');
  expect(panel.querySelector('pre')?.textContent).toBe(answer);
  expect(panel.querySelector('a,img')).toBeNull();
  await click('Copy answer');
  expect(host.copy).toHaveBeenCalledExactlyOnceWith(answer);
  expect(button('Copied')).toBeTruthy();
  await click('Retry');
  expect(host.prepare.mock.calls[1][0]).not.toBe(request);
  expect(phase()).toBe('review');
  expect(host.ask).toHaveBeenCalledOnce();
  await click('Edit');
  expect(host.cancel).toHaveBeenCalledExactlyOnceWith(host.prepare.mock.calls[1][0]);
  expect(panel.querySelector('textarea')?.value).toBe(question);
});

it('waits for the end of a long review and cancels an in-flight reply on Escape', async () => {
  const preview = review(true);
  host.prepare.mockResolvedValueOnce(preview);
  let finish!: (text: string) => void;
  host.ask.mockReturnValueOnce(new Promise<string>((resolve) => { finish = resolve; }));
  const node = body();
  Object.defineProperties(node, { scrollHeight: { value: 320 }, clientHeight: { value: 100 } });
  await act(async () => panel.querySelector('input')!.click());
  await click('Review request');
  expect(host.prepare).toHaveBeenCalledWith(expect.any(String), target, question, true);
  expect(panel.querySelector('pre')?.textContent).toBe(preview.body);
  expect(button('Scroll to review').disabled).toBe(true);
  await click('Scroll to review');
  expect(host.ask).not.toHaveBeenCalled();
  await act(async () => {
    node.scrollTop = 220;
    node.dispatchEvent(new Event('scroll'));
  });
  await click('Ask once');
  expect(phase()).toBe('asking');
  await escape();
  expect(host.close).toHaveBeenCalledOnce();
  expect(host.cancel).toHaveBeenCalledExactlyOnceWith(host.prepare.mock.calls[0][0]);
  await act(async () => finish('late reply'));
  expect(panel.textContent).not.toContain('late reply');
});

it('does not close or send while composing and rejects unsafe input before review', async () => {
  const field = panel.querySelector('textarea')!;
  const composition = (type: string) => act(async () => {
    field.dispatchEvent(new CompositionEvent(type, { bubbles: true }));
  });
  await composition('compositionstart');
  await escape();
  await click('Review request');
  expect(host.close).not.toHaveBeenCalled();
  expect(host.prepare).not.toHaveBeenCalled();
  await composition('compositionend');
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(field, 'line\u202e');
    field.dispatchEvent(new Event('input', { bubbles: true }));
  });
  expect(button('Review request').disabled).toBe(true);
  expect(panel.querySelector('[role=alert]')?.textContent).toContain('control');
  await escape();
  expect(host.close).toHaveBeenCalledOnce();
});

it('releases both pending and late review tokens when the owner disappears', async () => {
  let resolve!: (value: AsidePreview) => void;
  host.prepare.mockReturnValueOnce(new Promise<AsidePreview>((done) => { resolve = done; }));
  await click('Review request');
  expect(phase()).toBe('preparing');
  const request = host.prepare.mock.calls[0][0];
  current = false;
  await act(async () => root.render(null));
  expect(host.cancel).toHaveBeenCalledExactlyOnceWith(request);
  await act(async () => resolve(review()));
  expect(host.cancel.mock.calls).toEqual([[request], [request]]);
  expect(panel.textContent).toBe('');
  expect(host.ask).not.toHaveBeenCalled();
});

it('discards an off-owner or unrequested preview and hides raw bridge and provider errors', async () => {
  host.prepare.mockResolvedValueOnce(review(true)).mockRejectedValueOnce('hidden provider details');
  await click('Review request');
  expect(phase()).toBe('failed');
  expect(panel.textContent).not.toContain('safe text');
  expect(host.cancel).toHaveBeenCalledOnce();
  await click('Retry');
  expect(phase()).toBe('failed');
  expect(panel.textContent).not.toContain('hidden provider details');
  await click('Retry');
  current = false;
  await click('Ask once');
  expect(host.ask).not.toHaveBeenCalled();
  current = true;
  host.ask.mockRejectedValueOnce(new Error('hidden provider details'));
  await click('Ask once');
  expect(panel.textContent).toContain('provider charge');
  expect(panel.textContent).not.toContain('hidden provider details');
  await click('Retry');
  host.ask.mockResolvedValueOnce('hidden\u202e');
  await click('Ask once');
  expect(phase()).toBe('failed');
  expect(panel.textContent).not.toContain('hidden');
});
