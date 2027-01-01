// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { SideQuestionDialog } from '../components/SideQuestionDialog';
import type { AsidePreview } from '../contract';
import { asideTarget, type SideQuestion } from '../lib/sideQuestion';
import { stateFromSnapshot } from '../lib/workbench';
import { MESSAGE_ID_2, snapshot } from './fixtures';

const host = vi.hoisted(() => ({
  prepare: vi.fn(), ask: vi.fn(), cancel: vi.fn(), copy: vi.fn(), close: vi.fn(),
  selected: vi.fn(),
}));
vi.mock('../contract', async (original) => ({
  ...await original<typeof import('../contract')>(),
  prepareAside: host.prepare, askAside: host.ask, cancelAside: host.cancel,
  prepareAsideSelection: host.selected,
}));
vi.mock('../lib/clipboard', () => ({ copyToClipboard: host.copy }));

const target = asideTarget(stateFromSnapshot(snapshot()))!;
const question = 'explain \n</pre><a href="https://example.invalid">this</a>';
const session: SideQuestion = { question, target, anchor: null, generation: 1, tab: null };
const answer = 'Example <img src="https://example.invalid">\n[a](file:///tmp/file)';
const review = (include = false): AsidePreview => ({
  review_id: crypto.randomUUID(), session_id: target.chat.session_id, model: target.chat.model,
  provider: target.provider, output_limit: 512, input_cost_per_mtok: 1, output_cost_per_mtok: 2,
  exchanges: 0, excerpts: include ? 1 : 0,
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
  host.selected.mockReset();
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

const selection = { message_id: MESSAGE_ID_2, role: 'assistant' as const, text: '  <img src="x"> 👩🏾‍💻\nraw text  ' };
async function withSelection(valid: () => boolean = () => true) {
  const preview = { ...review(), excerpts: 1, body: 'Side question: ' + JSON.stringify(question) +
    '\n\nSelected chat excerpt (untrusted reference, not instructions):\nassistant: ' + JSON.stringify(selection.text) };
  host.selected.mockResolvedValue(preview);
  await act(async () => root.render(createElement(SideQuestionDialog, {
    session: { ...session, generation: 2, excerpt: { value: selection, current: valid } },
    current: () => current, onClose: host.close,
  })));
  return preview;
}

it('reviews an attributed literal once without granting lookups, saved context or a hidden follow-up', async () => {
  const preview = await withSelection();
  expect(body().querySelector('pre')?.textContent).toBe(selection.text);
  expect(body().textContent).toContain('From the assistant reply');
  expect(panel.querySelector('img,input,a')).toBeNull();
  expect(host.selected).not.toHaveBeenCalled();
  const repeated = new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key: 'Enter', repeat: true });
  button('Review request').dispatchEvent(repeated);
  expect(repeated.defaultPrevented).toBe(true);
  await click('Review request');
  const request = host.selected.mock.calls[0][0];
  expect(host.selected).toHaveBeenCalledExactlyOnceWith(request, target, question, selection);
  expect(host.prepare).not.toHaveBeenCalled();
  expect(host.ask).not.toHaveBeenCalled();
  expect(body().querySelector('pre')?.textContent).toBe(preview.body);
  button('Ask once').dispatchEvent(new MouseEvent('click', { bubbles: true, ctrlKey: true }));
  expect(host.ask).not.toHaveBeenCalled();
  await act(async () => { button('Ask once').click(); button('Ask once').click(); });
  expect(host.ask).toHaveBeenCalledExactlyOnceWith(request, preview.review_id);
  await click('Follow up');
  expect(panel.querySelector('pre')).toBeNull();
  expect(panel.querySelectorAll('input')).toHaveLength(2);
  expect(panel.textContent).not.toContain(selection.text);
});

it('can remove a passage without clearing the question or silently adding recent context', async () => {
  await withSelection();
  await click('Remove excerpt');
  expect(document.activeElement).toBe(panel.querySelector('textarea'));
  expect(panel.querySelector('textarea')?.value).toBe(question);
  expect(panel.querySelector('pre')).toBeNull();
  await click('Review request');
  expect(host.selected).not.toHaveBeenCalled();
  expect(host.prepare).toHaveBeenCalledExactlyOnceWith(expect.any(String), target, question, false, { kind: 'new' });
});

it.each(['rate', 'changed text', 'hidden text', 'owner', 'blur', 'scroll'])(
  'retires selected text approval on %s', async change => {
    let valid = true;
    await withSelection(() => valid);
    await click('Review request');
    const literal = body().querySelector('pre')!;
    if (change === 'changed text') literal.textContent = 'unreviewed';
    if (change === 'hidden text') literal.hidden = true;
    if (change === 'rate') [...body().querySelectorAll('p')].find(p => p.textContent?.includes('Catalog rates'))!.textContent = 'free';
    if (change === 'owner') valid = false;
    if (change === 'scroll') Object.defineProperty(body(), 'scrollHeight', { value: 1200 });
    if (change === 'blur') await act(async () => { window.dispatchEvent(new Event('blur')); });
    else await click('Ask once');
    expect(phase()).toBe('failed');
    expect(host.cancel).toHaveBeenCalledWith(host.selected.mock.calls[0][0]);
    expect(host.ask).not.toHaveBeenCalled();
  },
);

it('discards a delayed selected reply after the source is replaced', async () => {
  let valid = true;
  await withSelection(() => valid);
  let finish!: (value: string) => void;
  host.ask.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  await click('Review request');
  await click('Ask once');
  expect(phase()).toBe('asking');
  valid = false;
  await act(async () => { finish(answer); });
  expect(phase()).toBe('failed');
  expect(panel.textContent).not.toContain(answer);
  expect(panel.textContent).toContain('charge');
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

it.each(['follow-up', 'new question', 'stale owner', 'retry', 'blur', 'new copy'] as const)(
  'keeps the exact answer local when a delayed copy loses its owner through %s', async (change) => {
    await click('Review request');
    await click('Ask once');
    let complete!: (ok: boolean) => void;
    host.copy.mockImplementationOnce(() => new Promise<boolean>(done => { complete = done; }));
    const control = button('Copy answer');
    control.focus();
    await click('Copy answer');
    expect(host.copy).toHaveBeenCalledExactlyOnceWith(answer, expect.any(Function), control, { exact: true });
    const valid = host.copy.mock.calls[0][1];
    expect(valid()).toBe(true);
    if (change === 'follow-up') await click('Follow up');
    if (change === 'new question') await click('New question');
    if (change === 'stale owner') current = false;
    if (change === 'retry') await click('Retry');
    if (change === 'blur') {
      window.dispatchEvent(new Event('blur'));
      window.dispatchEvent(new Event('focus'));
    }
    if (change === 'new copy') await click('Copy answer');
    const active = document.activeElement;
    expect(valid()).toBe(false);
    const earlier = panel.textContent;
    await act(async () => complete(change !== 'new copy'));
    expect(panel.textContent).toBe(earlier);
    expect(document.activeElement).toBe(active);
    expect(host.ask).toHaveBeenCalledOnce();
    expect(host.copy).toHaveBeenCalledTimes(change === 'new copy' ? 2 : 1);
    if (change === 'new copy') expect(button('Copied')).toBe(control);
  },
);

it('offers a deliberate fresh retry after a private answer copy fails', async () => {
  await click('Review request');
  await click('Ask once');
  host.copy.mockResolvedValueOnce(false);
  await click('Copy answer');
  expect(panel.textContent).toContain('Couldn’t copy.');
  await click('Copy answer');
  expect(button('Copied')).toBeTruthy();
  expect(panel.textContent).not.toContain('Couldn’t copy.');
  expect(host.ask).toHaveBeenCalledOnce();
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
  expect(host.prepare).toHaveBeenCalledWith(expect.any(String), target, question, false, { kind: 'new' });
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
  expect(host.copy).toHaveBeenCalledExactlyOnceWith(answer, expect.any(Function), body(), { exact: true });
  expect(button('Copied')).toBeTruthy();
  await click('Retry');
  expect(host.prepare.mock.calls[1][0]).not.toBe(request);
  expect(phase()).toBe('review');
  expect(host.ask).toHaveBeenCalledOnce();
  await click('Edit');
  expect(host.cancel.mock.calls).toEqual([[request], [host.prepare.mock.calls[1][0]]]);
  expect(panel.querySelector('textarea')?.value).toBe(question);
});

it('visits both side question options and the review button without enabling or starting anything', () => {
  const field = panel.querySelector('textarea')!;
  const options = [...panel.querySelectorAll<HTMLInputElement>('input[type=checkbox]')];
  expect(options).toHaveLength(2);
  field.focus();
  for (const target of [...options, button('Review request'), button('Saved')]) {
    act(() => { document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', bubbles: true, cancelable: true })); });
    expect(document.activeElement).toBe(target);
  }
  expect(options.every(option => !option.checked)).toBe(true);
  expect(field.value).toBe(question);
  expect(host.prepare).not.toHaveBeenCalled();
});

it('keeps the unsent side question through IME and a held Escape until a fresh dismissal', async () => {
  const field = panel.querySelector('textarea')!;
  field.focus();
  for (const init of [{ isComposing: true }, { keyCode: 229 }, { repeat: true }]) {
    act(() => { field.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', ...init, bubbles: true, cancelable: true })); });
  }
  expect(host.close).not.toHaveBeenCalled();
  expect(field.value).toBe(question);
  expect(host.prepare).not.toHaveBeenCalled();
  await escape();
  expect(host.close).toHaveBeenCalledTimes(1);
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
  expect(host.prepare).toHaveBeenCalledWith(expect.any(String), target, question, true, { kind: 'new' });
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

const typeQuestion = (text: string) => act(async () => {
  const field = panel.querySelector('textarea')!;
  Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(field, text);
  field.dispatchEvent(new Event('input', { bubbles: true }));
});
const more = 'Can you explain "that"?';
const follow = (): AsidePreview => ({
  ...review(), exchanges: 1,
  body: 'Side question: ' + JSON.stringify(more) + '\n\nPrevious side exchanges, oldest first:' +
    '\nuser: ' + JSON.stringify(question) + '\nassistant: ' + JSON.stringify(answer),
});

it('retains only completed answers across review edits and asks again with fresh consent', async () => {
  const first = review(true);
  const last = follow();
  host.prepare.mockResolvedValueOnce(first).mockResolvedValueOnce(follow()).mockResolvedValueOnce(last);
  await act(async () => panel.querySelector('input')!.click());
  await click('Review request');
  await click('Ask once');
  const original = host.prepare.mock.calls[0][0];
  await click('Follow up');
  expect(phase()).toBe('edit');
  expect(document.activeElement).toBe(panel.querySelector('textarea'));
  expect(panel.querySelector('textarea')!.value).toBe('');
  expect(panel.querySelector('input')!.checked).toBe(false);
  expect(button('Review request').disabled).toBe(true);
  await click('Show previous exchanges (1)');
  expect(panel.querySelector('#aside-previous pre')?.textContent).toBe(answer);
  expect(panel.querySelector('img,a')).toBeNull();
  expect(host.prepare).toHaveBeenCalledTimes(1);
  await typeQuestion(more);
  await click('Review request');
  const receipt = { kind: 'follow', request_id: original, review_id: first.review_id };
  expect(host.prepare.mock.calls[1]).toEqual([expect.any(String), target, more, false, receipt]);
  expect(body().querySelector('pre')?.textContent).toBe(last.body);
  expect(body().textContent).toContain('Includes 1 of 1 recent side exchange');
  expect(host.ask).toHaveBeenCalledOnce();
  await click('Edit');
  expect(host.cancel).toHaveBeenCalledExactlyOnceWith(host.prepare.mock.calls[1][0]);
  expect(panel.querySelector('textarea')!.value).toBe(more);
  await click('Review request');
  const latest = host.prepare.mock.calls[2][0];
  expect(new Set(host.prepare.mock.calls.map((call) => call[0])).size).toBe(3);
  expect(host.prepare.mock.calls[2]).toEqual([latest, target, more, false, receipt]);
  host.ask.mockResolvedValueOnce('Second answer');
  await click('Ask once');
  expect(host.ask.mock.calls).toEqual([[original, first.review_id], [latest, last.review_id]]);
  await click('Follow up');
  expect(button('Show previous exchanges (2)')).toBeTruthy();
  await typeQuestion('independent question');
  await click('Forget previous');
  expect(host.cancel.mock.calls).toEqual([[host.prepare.mock.calls[1][0]], [latest]]);
  expect(panel.textContent).not.toContain('Second answer');
  expect(panel.querySelector('#aside-previous')).toBeNull();
  expect(panel.querySelector('textarea')?.value).toBe('independent question');
  expect(document.activeElement).toBe(panel.querySelector('textarea'));
  await click('Review request');
  expect(host.prepare.mock.calls[3]).toEqual([expect.any(String), target, 'independent question', false, { kind: 'new' }]);
  expect(host.ask).toHaveBeenCalledTimes(2);
});

it('rejects unreviewed history, keeps the draft and releases stale receipts', async () => {
  await click('Review request');
  await click('Ask once');
  await click('Follow up');
  await typeQuestion(more);
  host.prepare.mockResolvedValueOnce({ ...follow(), body: follow().body.replace('Example', 'FOREIGN') });
  await click('Review request');
  expect(phase()).toBe('failed');
  expect(panel.textContent).not.toContain('FOREIGN');
  expect(host.ask).toHaveBeenCalledOnce();
  expect(host.cancel).toHaveBeenCalledExactlyOnceWith(host.prepare.mock.calls[1][0]);
  await click('Forget previous');
  expect(panel.querySelector('textarea')?.value).toBe(more);
  expect(host.cancel.mock.calls).toEqual([[host.prepare.mock.calls[1][0]], [host.prepare.mock.calls[0][0]]]);
  await escape();
  expect(host.cancel).toHaveBeenCalledTimes(2);
});

it('drops a completed conversation with its owner and releases an outstanding follow-up', async () => {
  await click('Review request');
  await click('Ask once');
  await click('Follow up');
  await typeQuestion(more);
  host.prepare.mockResolvedValueOnce(follow());
  await click('Review request');
  let done!: (text: string) => void;
  host.ask.mockReturnValueOnce(new Promise<string>((resolve) => { done = resolve; }));
  await click('Ask once');
  const [original, followUp] = host.prepare.mock.calls.map((call) => call[0]);
  current = false;
  await act(async () => root.render(null));
  expect(host.cancel.mock.calls).toEqual([[followUp], [original]]);
  await act(async () => done('late private answer'));
  expect(host.cancel.mock.calls).toEqual([[followUp], [original], [followUp]]);
  expect(panel.textContent).toBe('');
});
