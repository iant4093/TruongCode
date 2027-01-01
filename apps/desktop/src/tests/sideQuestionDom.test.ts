// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { getContextMenuRequest, hideContextMenu } from '../components/ContextMenu';
import { startSideRequest } from '../components/SideRequest';
import { SideQuestionDialog } from '../components/SideQuestionDialog';
import type { AsidePreview } from '../contract';
import { asideTarget, type SideQuestion } from '../lib/sideQuestion';
import { reviewAtEnd } from '../lib/reviewScroll';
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
  hideContextMenu();
  document.getSelection()?.removeAllRanges();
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

it('requires a visible final line to account for fractional review scroll rounding', () => {
  const node = document.createElement('div');
  const tail = document.createElement('pre');
  node.append(tail);
  panel.append(node);
  Object.defineProperties(node, {
    currentCSSZoom: { value: 1.2, configurable: true }, clientHeight: { value: 100 }, scrollHeight: { value: 650 },
  });
  node.getBoundingClientRect = () => new DOMRect(0, 120, 480, 120);
  tail.getBoundingClientRect = () => new DOMRect(10, 20, 454, 208);
  node.scrollTop = 548.5;
  expect(reviewAtEnd(node)).toBe(true);
  node.scrollTop = 548;
  expect(reviewAtEnd(node)).toBe(false);
  node.scrollTop = 548.5;
  tail.hidden = true;
  expect(reviewAtEnd(node)).toBe(false);
  tail.hidden = false;
  tail.getBoundingClientRect = () => new DOMRect(10, 20, 454, 220.1);
  expect(reviewAtEnd(node)).toBe(false);
  tail.getBoundingClientRect = () => new DOMRect(10, 20, 454, 185);
  Object.defineProperty(node, 'currentCSSZoom', { value: 1, configurable: true });
  expect(reviewAtEnd(node)).toBe(false);
  Object.defineProperty(node, 'currentCSSZoom', { value: 1.2 });
  Object.defineProperty(tail, 'scrollHeight', { value: 2 });
  expect(reviewAtEnd(node)).toBe(false);
  tail.remove();
  expect(reviewAtEnd(node)).toBe(false);
});

it.each([false, true])('reviews a zoomed request with selection %s and rechecks on click', async selection => {
  if (selection) await withSelection();
  await click('Review request');
  const node = body();
  Object.defineProperties(node, {
    currentCSSZoom: { value: 1.2 }, clientHeight: { value: 100 }, scrollHeight: { value: 650 },
  });
  node.getBoundingClientRect = () => new DOMRect(0, 120, 480, 120);
  node.querySelector('pre')!.getBoundingClientRect = () => new DOMRect(10, 20, 454, 208);
  const scroll = (top: number) => act(async () => {
    node.scrollTop = top;
    node.dispatchEvent(new Event('scroll'));
  });
  await scroll(548);
  expect(button('Scroll to review').disabled).toBe(true);
  await scroll(548.5);
  expect(button('Ask once').disabled).toBe(false);
  expect(host.ask).not.toHaveBeenCalled();
  if (!selection) {
    node.scrollTop = 548;
    await click('Ask once');
    expect(host.ask).not.toHaveBeenCalled();
    expect(button('Scroll to review').disabled).toBe(true);
    await scroll(548.5);
  }
  await click('Ask once');
  expect(host.ask).toHaveBeenCalledOnce();
});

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

const readKey = (node: HTMLElement, key: string, extra: KeyboardEventInit = {}) => {
  const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...extra });
  node.dispatchEvent(event);
  return event.defaultPrevented;
};
const reply = () => body().querySelector<HTMLElement>('[data-side-answer]')!;
const richAnswer = '# Notes\n\n' + answer + '\n\n| Time | Platform |\n|---:|---|\n| 20 ms | Windows |\n\n';

it('selects one rendered reply while Copy answer and a reviewed follow-up retain the entire original', async () => {
  const preview = { ...follow(), body: follow().body.replace(JSON.stringify(answer), JSON.stringify(richAnswer)) };
  host.ask.mockResolvedValueOnce(richAnswer);
  host.prepare.mockResolvedValueOnce(review()).mockResolvedValueOnce(preview);
  await click('Review request');
  expect(readKey(body(), 'a', { ctrlKey: true })).toBe(false);
  await click('Ask once');
  expect(document.activeElement).toBe(body());
  expect(reply().querySelector('table')?.rows[1].textContent).toBe('20 msWindows');
  expect(reply().querySelector('a,img')).toBeNull();
  expect(readKey(body(), 'a', { metaKey: true })).toBe(true);
  const selection = window.getSelection()!;
  expect(reply().contains(selection.anchorNode) && reply().contains(selection.focusNode)).toBe(true);
  expect(selection.toString()).toBe(reply().textContent);
  expect(selection.toString()).not.toContain(question);
  selection.removeAllRanges();
  expect(host.copy).not.toHaveBeenCalled();
  const copy = button('Copy answer');
  expect(copy.title).toContain('original text');
  copy.focus();
  await click('Copy answer');
  expect(host.copy).toHaveBeenCalledExactlyOnceWith(richAnswer, expect.any(Function), copy, { exact: true });
  await click('Show exact text');
  expect(document.activeElement).toBe(reply());
  expect(reply().textContent).toBe(richAnswer);
  expect(readKey(reply(), 'A', { ctrlKey: true })).toBe(true);
  expect(selection.toString()).toBe(richAnswer);
  await click('Show formatted answer');
  expect(document.activeElement).toBe(reply());
  expect(selection.isCollapsed).toBe(true);
  await click('Follow up');
  expect(body().querySelector('[data-side-answer]')).toBeNull();
  await click('Show previous exchanges (1)');
  expect(reply().getAttribute('aria-label')).toBe('Previous answer 1');
  expect(reply().querySelector('table')).toBeTruthy();
  await typeQuestion(more);
  expect(readKey(panel.querySelector('textarea')!, 'a', { ctrlKey: true })).toBe(false);
  await click('Review request');
  expect(body().querySelector('[data-side-answer]')).toBeNull();
  expect(body().querySelector('pre')?.textContent).toBe(preview.body);
  expect(host.ask).toHaveBeenCalledOnce();
  expect(host.copy).toHaveBeenCalledOnce();
});

it('keeps reading keys local to the focused owner and leaves modified keys and text selection alone', async () => {
  host.ask.mockResolvedValueOnce(richAnswer);
  await click('Review request');
  await click('Ask once');
  const region = reply();
  Object.defineProperties(body(), { scrollHeight: { value: 1200 }, clientHeight: { value: 240 } });
  region.focus();
  expect(readKey(region, 'ArrowDown')).toBe(true);
  expect(body().scrollTop).toBe(40);
  expect(readKey(region, 'PageDown')).toBe(true);
  expect(body().scrollTop).toBeGreaterThan(240);
  expect(readKey(region, 'Home')).toBe(true);
  expect(body().scrollTop).toBe(0);
  const table = region.querySelector('table')!;
  table.tabIndex = 0;
  table.focus();
  for (const init of [{ altKey: true }, { shiftKey: true }, { metaKey: true }, { isComposing: true }, { keyCode: 229 }]) {
    expect(readKey(table, 'a', { ctrlKey: true, ...init })).toBe(false);
  }
  expect(readKey(table, 'a', { ctrlKey: true })).toBe(true);
  expect(document.getSelection()?.toString()).toBe(region.textContent);
  expect(readKey(table, 'PageDown')).toBe(false);
  document.getSelection()!.removeAllRanges();
  expect(readKey(region, 'a', { metaKey: true })).toBe(false);
  expect(readKey(table, 'a', { metaKey: true, repeat: true })).toBe(true);
  region.hidden = true;
  expect(readKey(table, 'a', { ctrlKey: true })).toBe(true);
  region.hidden = false;
  current = false;
  expect(readKey(table, 'a', { ctrlKey: true })).toBe(true);
  expect(document.getSelection()?.isCollapsed).toBe(true);
  expect(body().scrollTop).toBe(0);
  expect(host.copy).not.toHaveBeenCalled();
});

it('navigates only explicitly revealed replies and preserves the current question, focus and review boundary', async () => {
  host.prepare.mockResolvedValueOnce(review()).mockResolvedValueOnce(follow());
  host.ask.mockResolvedValueOnce(answer).mockResolvedValueOnce(richAnswer);
  await click('Review request');
  await click('Ask once');
  expect(panel.querySelector('.aside-navigation')).toBeNull();
  await click('Follow up');
  await typeQuestion(more);
  const toggle = button('Show previous exchanges (1)');
  expect(toggle.getAttribute('aria-expanded')).toBe('false');
  expect(panel.querySelector('.aside-jumps')).toBeNull();
  expect(panel.textContent).not.toContain(answer);
  expect(readKey(toggle, 'Enter', { repeat: true })).toBe(true);
  expect(readKey(toggle, ' ', { isComposing: true })).toBe(true);
  await click('Show previous exchanges (1)');
  await click('Jump to previous answer 1');
  expect(document.activeElement).toBe(reply());
  expect(reply().textContent).toBe(answer);
  expect(readKey(reply(), 'a', { ctrlKey: true })).toBe(true);
  expect(document.getSelection()?.toString()).toBe(answer);
  await click('Back to question');
  expect(document.activeElement).toBe(panel.querySelector('textarea'));
  expect(panel.querySelector('textarea')!.value).toBe(more);
  expect(document.getSelection()?.isCollapsed).toBe(true);
  expect(host.ask).toHaveBeenCalledOnce();
  await click('Review request');
  expect(panel.querySelector('.aside-navigation')).toBeNull();
  expect(body().querySelector('pre')?.textContent).toBe(follow().body);
  await click('Ask once');
  expect(panel.querySelector('.aside-jumps')).toBeNull();
  await click('Show previous exchanges (1)');
  await click('Show exact text');
  const latest = reply();
  expect(latest.textContent).toBe(richAnswer);
  const old = button('Jump to previous answer 1');
  expect(readKey(old, 'Enter', { altKey: true })).toBe(true);
  await act(async () => { old.dispatchEvent(new MouseEvent('click', { bubbles: true, ctrlKey: true })); });
  expect(document.activeElement).toBe(latest);
  current = false;
  await click('Jump to previous answer 1');
  expect(document.activeElement).toBe(latest);
  current = true;
  await click('Jump to previous answer 1');
  expect(document.activeElement).toBe(panel.querySelector('#aside-previous [data-side-answer]'));
  await click('Jump to latest answer');
  expect(document.activeElement).toBe(latest);
  expect(latest.textContent).toBe(richAnswer);
  await click('Hide previous exchanges (1)');
  expect(document.activeElement).toBe(button('Show previous exchanges (1)'));
  expect(panel.querySelector('.aside-jumps')).toBeNull();
  expect(old.isConnected).toBe(false);
  expect(host.ask).toHaveBeenCalledTimes(2);
  expect(host.prepare).toHaveBeenCalledTimes(2);
  expect(host.copy).not.toHaveBeenCalled();
  expect(host.cancel).not.toHaveBeenCalled();
});

it('keeps history collapsed after an interrupted or invalid follow-up review', async () => {
  host.prepare.mockResolvedValueOnce(review()).mockRejectedValueOnce(new Error('unavailable'));
  await click('Review request');
  await click('Ask once');
  await click('Follow up');
  await typeQuestion(more);
  await click('Show previous exchanges (1)');
  await click('Review request');
  expect(phase()).toBe('failed');
  expect(panel.querySelector('[data-side-answer]')).toBeNull();
  expect(panel.querySelector('.aside-jumps')).toBeNull();
  await click('Show previous exchanges (1)');
  await click('Jump to previous answer 1');
  expect(document.activeElement).toBe(reply());
  await click('Back to message');
  expect(document.activeElement).toBe(body());
  await click('Edit');
  expect(panel.querySelector('.aside-jumps')).toBeNull();
  expect(panel.querySelector('textarea')!.value).toBe(more);
  expect(host.ask).toHaveBeenCalledOnce();
});

it('routes the keyboard menu only to an answer or its panel and blocks a stale owner from acting', async () => {
  host.ask.mockResolvedValueOnce(richAnswer);
  await click('Review request');
  expect(readKey(body(), 'F10', { shiftKey: true })).toBe(false);
  await click('Ask once');
  expect(readKey(body(), 'F10', { shiftKey: true })).toBe(true);
  expect(readKey(body(), 'ContextMenu')).toBe(true);
  expect(getContextMenuRequest()).toBeNull(); // synthetic keys cannot open a menu
  const region = reply();
  region.focus();
  expect(readKey(region, 'ContextMenu')).toBe(true);
  expect(readKey(region, 'F10', { shiftKey: true, isComposing: true })).toBe(false);
  expect(readKey(region, 'F10', { shiftKey: true, ctrlKey: true })).toBe(false);
  const select = document.getSelection()!;
  select.selectAllChildren(region);
  region.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true }));
  const previous = getContextMenuRequest()!;
  expect(previous.anchor).toBe(region);
  hideContextMenu();
  current = false;
  const before = select.toString();
  for (const item of previous.sections.flatMap(section => section.items)) await act(async () => item.onSelect());
  expect(previous.textActions!.nativeCopy()).toBeUndefined();
  expect(select.toString()).toBe(before);
  expect(host.copy).not.toHaveBeenCalled();
  expect(host.ask).toHaveBeenCalledOnce();
  current = true;
  await click('Follow up');
  expect(readKey(panel.querySelector('textarea')!, 'ContextMenu')).toBe(false);
  expect(select.isCollapsed).toBe(true);
});

it('offers only the visible selection or exact request on explicit copy and rejects a modified receipt', async () => {
  const preview = await withSelection();
  const excerpt = body().querySelector('pre')!;
  expect(excerpt.tabIndex).toBe(0);
  expect(excerpt.textContent).toBe(selection.text);
  expect(excerpt.childNodes).toHaveLength(1);
  expect(excerpt.getAttribute('dir')).toBe('ltr');
  expect(excerpt.getAttribute('aria-label')).toBe('Selected chat excerpt');
  excerpt.focus();
  const select = document.getSelection()!;
  select.selectAllChildren(excerpt);
  excerpt.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true }));
  const menu = getContextMenuRequest()!;
  expect(menu.anchor).toBe(excerpt);
  expect(menu.sections.flatMap(section => section.items).map(item => item.id))
    .toEqual(['generic-copy', 'generic-select-all']);
  expect(host.copy).not.toHaveBeenCalled();
  hideContextMenu();
  await act(async () => menu.sections[0].items[0].onSelect());
  expect(host.copy).toHaveBeenCalledExactlyOnceWith(selection.text, expect.any(Function), excerpt, { exact: true });
  await click('Review request');
  expect(menu.textActions!.nativeCopy()).toBeUndefined();
  const displayed = body().querySelector('pre')!;
  expect(displayed.tabIndex).toBe(0);
  expect(displayed.childNodes).toHaveLength(1);
  expect(displayed.textContent).toBe(preview.body);
  expect(displayed.querySelector('a,img,strong')).toBeNull();
  displayed.focus();
  select.selectAllChildren(displayed);
  displayed.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true }));
  const active = getContextMenuRequest()!;
  hideContextMenu();
  expect(active.textActions!.nativeCopy()).toBe(preview.body);
  displayed.firstChild!.nodeValue = 'Unreviewed replacement';
  displayed.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true }));
  expect(getContextMenuRequest()).toBeNull();
  expect(active.textActions!.nativeCopy()).toBeUndefined();
  await click('Ask once');
  expect(phase()).toBe('failed');
  expect(host.ask).not.toHaveBeenCalled();
  expect(host.copy).toHaveBeenCalledOnce();
});

it('forgets the dismissed menu owner after explicit focus, another pointer gesture or a blocked view', async () => {
  const events = vi.spyOn(document, 'addEventListener');
  const retired = vi.spyOn(document, 'removeEventListener');
  const focus = vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  try {
    await click('Review request');
    await click('Ask once');
    const region = reply();
    // A reply and its request label both own selection. Dispatch once
    // to every mounted region, in registration order as in a WebView.
    const removed = new Set(retired.mock.calls.filter(([name]) => name === 'selectstart').map(([, fn]) => fn));
    const handlers = events.mock.calls.filter(([name, fn]) => name === 'selectstart' && !removed.has(fn));
    expect(handlers.length).toBeGreaterThan(1);
    const attempt = () => {
      const preventDefault = vi.fn();
      const event: Partial<Event> = { target: document.body, isTrusted: true, cancelable: true, preventDefault };
      for (const [, handler] of handlers) {
        if (typeof handler === 'function') handler.call(document, event as Event);
      }
      return preventDefault.mock.calls.length;
    };
    for (const step of ['new focus', 'pointer', 'hidden', 'retired', 'current']) {
      region.focus();
      region.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true }));
      const item = document.createElement('button');
      item.dataset.contextMenu = '';
      panel.append(item);
      item.focus();
      hideContextMenu();
      item.remove();
      if (step === 'new focus') {
        button('Edit').focus();
        button('Edit').blur();
      }
      if (step === 'pointer') document.body.dispatchEvent(new Event('pointerdown', { bubbles: true }));
      region.hidden = step === 'hidden';
      current = step !== 'retired';
      expect(document.activeElement).toBe(document.body);
      expect(attempt()).toBe(step === 'current' ? 1 : 0);
      region.hidden = false;
      current = true;
      expect(document.getSelection()?.toString()).toBe(step === 'current' ? region.textContent : '');
    }
    expect(host.copy).not.toHaveBeenCalled();
    expect(host.ask).toHaveBeenCalledOnce();
  } finally {
    events.mockRestore();
    retired.mockRestore();
    focus.mockRestore();
  }
});

it('copies just the literal question on a fresh press and scopes text actions to it', async () => {
  const preview = await withSelection();
  await click('Review request');
  expect(panel.querySelector('[aria-label="Copy question"]')).toBeNull();
  await click('Ask once');
  const prompt = panel.querySelector<HTMLElement>('.aside-prompt')!;
  const copy = button('Copy question');
  expect(prompt.dir).toBe('auto');
  expect(prompt.tabIndex).toBe(0);
  expect(prompt.textContent).toBe(question);
  expect(prompt.childNodes).toHaveLength(1);
  expect(prompt.querySelector('a')).toBeNull();
  expect(readKey(copy, 'Enter', { repeat: true })).toBe(true);
  expect(readKey(copy, ' ', { isComposing: true })).toBe(true);
  copy.dispatchEvent(new MouseEvent('click', { ctrlKey: true, bubbles: true }));
  expect(host.copy).not.toHaveBeenCalled();

  prompt.focus();
  document.getSelection()!.selectAllChildren(prompt);
  prompt.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true }));
  const menu = getContextMenuRequest()!;
  expect(menu.anchor).toBe(prompt);
  await click('Copy question');
  expect(host.copy).not.toHaveBeenCalled();
  hideContextMenu();
  expect(menu.textActions!.nativeCopy()).toBe(question);
  copy.focus();
  await click('Copy question');
  expect(host.copy).toHaveBeenCalledExactlyOnceWith(question, expect.any(Function), copy, { exact: true });
  expect(host.copy.mock.calls[0][0]).not.toContain(selection.text);
  expect(host.copy.mock.calls[0][0]).not.toBe(preview.body);
  expect(copy.title).toBe('Question copied');
  expect(button('Copy answer').textContent).toBe('Copy answer');
  prompt.firstChild!.nodeValue = 'Unreviewed change';
  await click('Copy question');
  expect(host.copy).toHaveBeenCalledOnce();
  expect(host.ask).toHaveBeenCalledOnce();
});

it('reports a refused copy and revokes a delayed question copy on hiding earlier exchanges', async () => {
  await click('Review request');
  await click('Ask once');
  host.copy.mockResolvedValueOnce(false);
  await click('Copy question');
  expect(panel.querySelector('[role="alert"]')?.textContent).toContain('Select the question');
  await click('Follow up');
  await typeQuestion(more);
  expect(panel.querySelector('.aside-prompt')).toBeNull();
  await click('Show previous exchanges (1)');
  const copy = button('Copy previous question 1');
  copy.focus();
  let finish!: (ok: boolean) => void;
  host.copy.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  await click('Copy previous question 1');
  const [value, valid] = host.copy.mock.calls[1];
  expect(value).toBe(question);
  expect(valid()).toBe(true);
  await click('Hide previous exchanges (1)');
  expect(copy.isConnected).toBe(false);
  expect(valid()).toBe(false);
  await act(async () => finish(true));
  await click('Show previous exchanges (1)');
  expect(button('Copy previous question 1').title).toBe('Copy previous question 1');
  expect(panel.querySelector('textarea')?.value).toBe(more);
  expect(host.copy).toHaveBeenCalledTimes(2);
  expect(host.ask).toHaveBeenCalledOnce();
});

it('keeps timing with its completed request and excludes it from review, copy and the next question', async () => {
  let now = 300;
  const timer = vi.spyOn(performance, 'now').mockImplementation(() => now);
  try {
    const first = review();
    const next = follow();
    host.prepare.mockResolvedValueOnce(first).mockResolvedValueOnce(next);
    host.ask.mockImplementationOnce(async () => { now += 1250; return answer; })
      .mockImplementationOnce(async () => { now += 119980; return 'Next'; });
    const info = () => Array.from(panel.querySelectorAll('.aside-request'), node => node.textContent);
    await click('Review request');
    expect(info()).toEqual([]);
    now += 40000;
    await click('Ask once');
    const timing = first.model + ' · Request 1.3s';
    expect(info()).toEqual([timing]);
    const note = panel.querySelector<HTMLElement>('.aside-request')!;
    expect(note.tabIndex).toBe(-1);
    note.focus();
    document.getSelection()!.selectAllChildren(note);
    note.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true }));
    const menu = getContextMenuRequest()!;
    expect(menu.anchor).toBe(note);
    hideContextMenu();
    expect(menu.textActions!.nativeCopy()).toBe(timing);
    expect(reply().textContent).toBe(answer);
    await click('Copy answer');
    expect(host.copy.mock.calls[0][0]).toBe(answer);
    await click('Follow up');
    expect(menu.textActions!.nativeCopy()).toBeUndefined();
    expect(info()).toEqual([]);
    await typeQuestion(more);
    await click('Show previous exchanges (1)');
    expect(info()).toEqual([timing]);
    await click('Review request');
    expect(info()).toEqual([]);
    expect(body().querySelector('pre')!.textContent).toBe(next.body);
    await click('Ask once');
    const latest = next.model + ' · Request 2m';
    expect(info()).toEqual([latest]);
    await click('Show previous exchanges (1)');
    expect(info()).toEqual([latest, timing]);
    await click('New question');
    expect(info()).toEqual([]);
    expect(JSON.stringify(host.prepare.mock.calls)).not.toContain('1.3s');
  } finally {
    timer.mockRestore();
  }
});

it('omits a bad or unavailable clock without losing the approved model or exposing lookup sources', () => {
  const timer = vi.spyOn(performance, 'now');
  const approved = { ...review(), lookups: { choices: ['read'], sources: ['PRIVATE content'] } };
  try {
    for (const [start, end] of [[40, 39], [20, 20], [NaN, 1], [-1, 20], [10, Infinity], [0, 1e20]]) {
      timer.mockReturnValueOnce(start).mockReturnValueOnce(end);
      const elapsed = startSideRequest(approved)();
      expect(elapsed).toEqual({ model: approved.model, elapsed: null, afterLookup: true });
    }
    timer.mockImplementationOnce(() => { throw new Error('no timer'); });
    expect(startSideRequest(approved)().elapsed).toBeNull();
  } finally {
    timer.mockRestore();
  }
});

it.each(['failed', 'target changed', 'closed'])('withholds the answer receipt for a %s request', async change => {
  let complete!: (value: string) => void;
  host.ask.mockImplementationOnce(() => new Promise(resolve => { complete = resolve; }));
  await click('Review request');
  await click('Ask once');
  expect(panel.querySelector('.aside-request')).toBeNull();
  if (change === 'closed') await act(async () => root.render(null));
  if (change === 'target changed') {
    await act(async () => root.render(createElement(SideQuestionDialog, {
      session: { ...session, target: { ...target, created_at: target.created_at + 1 } },
      current: () => true, onClose: host.close,
    })));
  }
  await act(async () => complete(change === 'failed' ? '' : answer));
  expect(panel.querySelector('.aside-request,[data-side-answer]')).toBeNull();
  if (change === 'failed') expect(phase()).toBe('failed');
  if (change === 'target changed') expect(phase()).toBe('edit');
  expect(host.ask).toHaveBeenCalledOnce();
});
