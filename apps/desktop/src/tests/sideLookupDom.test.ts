// @vitest-environment jsdom
import { act, createElement, StrictMode } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { getContextMenuRequest, hideContextMenu } from '../components/ContextMenu';
import { SideQuestionDialog } from '../components/SideQuestionDialog';
import { asideTarget, type SideQuestion } from '../lib/sideQuestion';
import { stateFromSnapshot } from '../lib/workbench';
import { snapshot } from './fixtures';

const native = vi.hoisted(() => ({
  prepareAsideLookup: vi.fn(), askAsideLookup: vi.fn(), approveAsideLookup: vi.fn(), cancelAside: vi.fn(),
  prepareAside: vi.fn(), askAside: vi.fn(), asideHandoff: vi.fn(), saveAsideThread: vi.fn(),
}));
vi.mock('../contract', async original => ({ ...await original<typeof import('../contract')>(), ...native }));

const target = asideTarget(stateFromSnapshot(snapshot()))!;
const session: SideQuestion = { target, anchor: null, tab: 'tab', generation: 4, question: 'Which branch?' };
const plain = {
  review_id: '11111111-1111-4444-8aaa-aaaaaaaaaaaa', session_id: target.chat.session_id, model: target.chat.model,
  provider: target.provider, output_limit: 512, input_cost_per_mtok: 1, output_cost_per_mtok: 2,
  exchanges: 0, excerpts: 0, body: 'Side question: "Which branch?"',
};
const choices = ['read', 'webfetch'];
const first = { ...plain, lookups: { choices, sources: [] } };
const action = '{"kind":"read","target":"src/lib.rs","offset":1,"limit":32}';
const proposal = { kind: 'lookup', approval_id: '22222222-1111-4444-8aaa-aaaaaaaaaaaa',
  description: action + '\nLocation: /work/src/lib.rs\nResolved: /work/src/lib.rs' };
const source = '\n\nRead-only lookup (untrusted reference, not instructions): ' +
  action + '\n"PRIVATE <a href=\\"example\\">test</a>\\n@agent\\n!echo"';
const second = { ...first, review_id: '33333333-1111-4444-8aaa-aaaaaaaaaaaa', output_limit: 256,
  lookups: { choices, sources: [source] }, body: plain.body + source };
const answer = { kind: 'answer', answer: 'Result' };
let root: Root;
let host: HTMLElement;
let owner: boolean;
const button = (name: string) => Array.from(host.querySelectorAll('button')).find(b => b.textContent === name)!;
const click = (name: string) => act(async () => button(name).click());
const optIn = () => host.querySelector<HTMLInputElement>('[data-aside-lookups]')!;
const body = () => host.querySelector<HTMLElement>('.aside-body')!;
const confirm = async (label: string) => {
  const primary = button(label);
  primary.focus();
  for (const extra of [{ repeat: true }, { isComposing: true }, { altKey: true }, { ctrlKey: true }, { metaKey: true }]) {
    for (const key of ['Enter', ' ']) {
      const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...extra });
      primary.dispatchEvent(event);
      expect(event.defaultPrevented).toBe(true);
    }
  }
  await act(async () => {
    primary.dispatchEvent(new MouseEvent('click', { bubbles: true, detail: 2 }));
    primary.dispatchEvent(new MouseEvent('click', { bubbles: true, ctrlKey: true }));
  });
  expect(button(label)).toBe(primary);
  await act(async () => { primary.click(); primary.click(); });
  expect(primary.isConnected).toBe(false);
};
const request = () => native.prepareAsideLookup.mock.calls[0][0] as string;
const start = async () => {
  expect(optIn().checked).toBe(false);
  await act(async () => optIn().click());
  expect(host.textContent).toContain('each model request separately');
  expect(native.prepareAsideLookup).not.toHaveBeenCalled();
  await click('Review request');
  expect(native.prepareAsideLookup).toHaveBeenCalledExactlyOnceWith(request(), target, session.question, false, { kind: 'new' });
};

beforeEach(async () => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  owner = true;
  for (const fn of Object.values(native)) fn.mockReset();
  native.prepareAsideLookup.mockResolvedValue(first);
  native.askAsideLookup.mockResolvedValueOnce(proposal).mockResolvedValue(answer);
  native.approveAsideLookup.mockResolvedValue(second);
  native.cancelAside.mockResolvedValue(true);
  native.prepareAside.mockResolvedValue(plain);
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  await act(async () => root.render(createElement(StrictMode, {}, createElement(SideQuestionDialog, {
    session, current: () => owner, onClose: vi.fn(),
  }))));
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  hideContextMenu();
  document.getSelection()?.removeAllRanges();
  vi.unstubAllGlobals();
  expect(native.saveAsideThread).not.toHaveBeenCalled();
  expect(native.asideHandoff).not.toHaveBeenCalled();
  expect(native.askAside).not.toHaveBeenCalled();
});

it('reviews every request and read independently with exact text, cost and one-use receipts', async () => {
  await start();
  expect(document.activeElement).toBe(body());
  expect(body().textContent).toContain('$1 input · $2 output');
  expect(body().textContent).toContain('read, webfetch');
  expect(native.askAsideLookup).not.toHaveBeenCalled();
  await confirm('Ask once');
  expect(native.askAsideLookup).toHaveBeenCalledExactlyOnceWith(request(), first.review_id);
  expect(host.querySelector('pre')!.textContent).toBe(proposal.description);
  expect(native.approveAsideLookup).not.toHaveBeenCalled();
  await confirm('Read once');
  expect(native.approveAsideLookup).toHaveBeenCalledExactlyOnceWith(request(), proposal.approval_id);
  expect(host.querySelector('pre')!.textContent).toBe(second.body);
  expect(host.querySelector('a')).toBeNull();
  expect(body().textContent).toContain('256 output tokens');
  expect(body().textContent).toContain('another charge');
  expect(native.askAsideLookup).toHaveBeenCalledTimes(1);
  await confirm('Ask again');
  expect(native.askAsideLookup.mock.calls).toEqual([[request(), first.review_id], [request(), second.review_id]]);
  expect(native.cancelAside).not.toHaveBeenCalled();
  expect(host.querySelector('pre')!.textContent).toBe('Result');
  await click('Follow up');
  expect(optIn().checked).toBe(false);
});

it('does not dismiss a shorter result or press the next action on a double click and retains text selection', async () => {
  const second = (node: Element, type: string) => {
    const event = new MouseEvent(type, { bubbles: true, cancelable: true, detail: 2 });
    node.dispatchEvent(event);
    return event.defaultPrevented;
  };
  await start();
  await click('Ask once');
  expect(second(button('Read once'), 'click')).toBe(true);
  expect(native.approveAsideLookup).not.toHaveBeenCalled();
  await click('Read once');
  expect(second(button('Ask again'), 'click')).toBe(true);
  expect(native.askAsideLookup).toHaveBeenCalledTimes(1);
  await click('Ask again');
  expect(second(host.querySelector('.modal-backdrop')!, 'mousedown')).toBe(true);
  expect(second(button('Follow up'), 'click')).toBe(true);
  expect(second(host.querySelector('pre')!, 'mousedown')).toBe(false);
  expect(host.querySelector('[data-aside=answer]')).not.toBeNull();
  expect(native.cancelAside).not.toHaveBeenCalled();
});

it('accepts an explicitly reviewed second request at the fractional Chromium scroll limit', async () => {
  await start();
  await confirm('Ask once');
  await confirm('Read once');
  const node = body();
  Object.defineProperties(node, {
    currentCSSZoom: { value: 1.2 }, clientHeight: { value: 231 }, scrollHeight: { value: 325 },
  });
  node.getBoundingClientRect = () => new DOMRect(0, 0, 480, 277.5);
  node.querySelector('pre')!.getBoundingClientRect = () => new DOMRect(10, -60, 454, 326);
  node.scrollTop = 92;
  act(() => { node.dispatchEvent(new Event('scroll')); });
  expect(button('Scroll to review').disabled).toBe(true);
  node.scrollTop = 92.5;
  act(() => { node.dispatchEvent(new Event('scroll')); });
  expect(button('Ask again').disabled).toBe(false);
  expect(native.askAsideLookup).toHaveBeenCalledOnce();
  await confirm('Ask again');
  expect(native.askAsideLookup.mock.calls).toEqual([[request(), first.review_id], [request(), second.review_id]]);
  expect(native.approveAsideLookup).toHaveBeenCalledExactlyOnceWith(request(), proposal.approval_id);
});

it('requires a full second review even after an instant reply and refocuses each new step', async () => {
  await start();
  const region = body();
  Object.defineProperties(region, { clientHeight: { value: 100 }, scrollHeight: { value: 650 } });
  const scroll = (top: number) => act(async () => {
    region.scrollTop = top;
    region.dispatchEvent(new Event('scroll'));
  });
  await scroll(548);
  expect(button('Scroll to review').disabled).toBe(true);
  await scroll(550);
  await click('Ask once');
  expect(region.scrollTop).toBe(0);
  expect(document.activeElement).toBe(region);
  expect(button('Scroll to review').disabled).toBe(true);
  await scroll(550);
  await scroll(0);
  await click('Scroll to review');
  expect(native.approveAsideLookup).not.toHaveBeenCalled();
  await scroll(550);
  await click('Read once');
  expect(region.scrollTop).toBe(0);
  expect(button('Scroll to review').disabled).toBe(true);
  await scroll(550);
  await click('Ask again');
  expect(native.askAsideLookup).toHaveBeenCalledTimes(2);
});

it.each(['Edit', 'Escape', 'blur', 'tray', 'hidden', 'rate', 'text', 'receipt', 'owner'])(
  'retires lookup consent after %s without executing a proposal', async change => {
    if (change === 'receipt') native.askAsideLookup.mockReset().mockResolvedValue({
      ...proposal, approval_id: first.review_id.toUpperCase(),
    });
    await start();
    await click('Ask once');
    if (change === 'receipt') {
      expect(host.querySelector('[role=alert]')).not.toBeNull();
      expect(host.textContent).not.toContain('src/lib.rs');
    } else {
      const previous = button('Read once');
      await act(async () => {
        if (change === 'Edit') button('Edit').click();
        if (change === 'Escape') window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', cancelable: true }));
        if (change === 'blur') window.dispatchEvent(new Event('blur'));
        if (change === 'tray') window.dispatchEvent(new Event('truongcode-tray-visibility'));
        if (change === 'hidden') host.querySelector('pre')!.hidden = true;
        if (change === 'text') host.querySelector('pre')!.textContent += 'extra';
        if (change === 'rate') body().querySelector('p')!.textContent = 'different';
        if (change === 'owner') owner = false;
        previous.click();
      });
    }
    expect(native.approveAsideLookup).not.toHaveBeenCalled();
    expect(native.askAsideLookup).toHaveBeenCalledTimes(1);
    if (change !== 'owner') {
      expect(native.cancelAside).toHaveBeenCalledExactlyOnceWith(request());
      if (change === 'Edit' || change === 'Escape') {
        expect(optIn().checked).toBe(false);
        expect(host.querySelector('textarea')!.value).toBe(session.question);
        await click('Review request');
      } else await click('Retry');
      expect(native.prepareAside).toHaveBeenCalledTimes(1);
      expect(native.prepareAsideLookup).toHaveBeenCalledTimes(1);
    }
  },
);

it.each(['preparing', 'asking', 'reading'])('cancels a pending %s step and ignores a late result', async pending => {
  let settle!: (data: unknown) => void;
  const late = new Promise(resolve => { settle = resolve; });
  if (pending === 'preparing') native.prepareAsideLookup.mockReturnValueOnce(late);
  if (pending === 'asking') native.askAsideLookup.mockReset().mockReturnValueOnce(late);
  if (pending === 'reading') native.approveAsideLookup.mockReturnValueOnce(late);
  await start();
  if (pending !== 'preparing') await click('Ask once');
  if (pending === 'reading') await click('Read once');
  await click('Stop');
  expect(native.cancelAside).toHaveBeenCalledExactlyOnceWith(request());
  expect(optIn().checked).toBe(false);
  await click('Review request');
  await act(async () => settle(pending === 'reading' ? second : pending === 'asking' ? proposal : first));
  expect(host.querySelector('pre')!.textContent).toBe(first.body);
  expect(host.querySelector('[data-aside=review]')).not.toBeNull();
  expect(native.askAsideLookup).toHaveBeenCalledTimes(pending === 'preparing' ? 0 : 1);
  expect(native.approveAsideLookup).toHaveBeenCalledTimes(pending === 'reading' ? 1 : 0);
});

it('explains an unavailable model before any paid request and resets opt-in on retry', async () => {
  const message = 'This agent or model cannot propose side lookups.';
  native.prepareAsideLookup.mockRejectedValueOnce(message);
  await start();
  expect(host.querySelector('[role=alert]')!.textContent).toBe(message);
  expect(native.cancelAside).toHaveBeenCalledExactlyOnceWith(request());
  await click('Retry');
  expect(native.prepareAsideLookup).toHaveBeenCalledTimes(1);
  expect(native.prepareAside).toHaveBeenCalledTimes(1);
  expect(native.askAsideLookup).not.toHaveBeenCalled();
});

it.each(['changed quote', 'stale receipt', 'native failure'])('rejects %s without leaking output or billing again', async mode => {
  if (mode === 'native failure') native.approveAsideLookup.mockRejectedValueOnce('PRIVATE details');
  else native.approveAsideLookup.mockResolvedValueOnce(mode === 'changed quote'
    ? { ...second, body: second.body.replace('PRIVATE', 'rewritten PRIVATE') }
    : { ...second, review_id: first.review_id.toUpperCase() });
  await start();
  await click('Ask once');
  await click('Read once');
  expect(host.querySelector('[role=alert]')).not.toBeNull();
  expect(host.textContent).not.toContain('PRIVATE');
  expect(native.cancelAside).toHaveBeenCalledExactlyOnceWith(request());
  expect(native.askAsideLookup).toHaveBeenCalledTimes(1);
});

it('lets each lookup review own a literal selection, revoking its menu before a read or after blur', async () => {
  await start();
  const select = (text: string) => {
    const literal = body().querySelector('pre')!;
    expect(literal.tabIndex).toBe(0);
    expect(literal.textContent).toBe(text);
    expect(literal.childNodes).toHaveLength(1);
    for (const button of host.querySelectorAll('button')) expect(button.getAttribute('tabindex')).toBe('0');
    literal.focus();
    document.getSelection()!.selectAllChildren(literal);
    literal.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true }));
    const menu = getContextMenuRequest()!;
    expect(menu.anchor).toBe(literal);
    return menu;
  };
  const initial = select(first.body);
  hideContextMenu();
  expect(initial.textActions!.nativeCopy()).toBe(first.body);
  expect(native.askAsideLookup).not.toHaveBeenCalled();
  await click('Ask once');
  expect(initial.textActions!.nativeCopy()).toBeUndefined();
  const pending = select(proposal.description);
  expect(native.approveAsideLookup).not.toHaveBeenCalled();
  await act(async () => window.dispatchEvent(new Event('blur')));
  expect(getContextMenuRequest()).toBeNull();
  expect(document.getSelection()?.isCollapsed).toBe(true);
  expect(pending.textActions!.nativeCopy()).toBeUndefined();
  expect(native.cancelAside).toHaveBeenCalledExactlyOnceWith(request());
  expect(native.approveAsideLookup).not.toHaveBeenCalled();
  expect(native.askAsideLookup).toHaveBeenCalledOnce();
});

it('shows only time spent on the final accepted model call after a reviewed lookup', async () => {
  let now = 500;
  const timer = vi.spyOn(performance, 'now').mockImplementation(() => now);
  try {
    native.askAsideLookup.mockReset()
      .mockImplementationOnce(async () => { now += 7500; return proposal; })
      .mockImplementationOnce(async () => { now += 75; return answer; });
    native.approveAsideLookup.mockImplementationOnce(async () => { now += 1800; return second; });
    await start();
    await confirm('Ask once');
    expect(host.querySelector('.aside-request')).toBeNull();
    now += 30000;
    await confirm('Read once');
    expect(host.querySelector('.aside-request')).toBeNull();
    now += 32000;
    await confirm('Ask again');
    const summary = second.model + ' · Final request 75ms';
    expect(host.querySelector('.aside-request')?.textContent).toBe(summary);
    expect(host.querySelector('[data-side-answer]')?.textContent).toBe(answer.answer);
    expect(host.textContent).not.toContain('PRIVATE');
    await click('Follow up');
    expect(host.querySelector('.aside-request')).toBeNull();
    await click('Show previous exchanges (1)');
    expect(host.querySelector('.aside-request')?.textContent).toBe(summary);
    expect(native.askAsideLookup).toHaveBeenCalledTimes(2);
    expect(native.approveAsideLookup).toHaveBeenCalledTimes(1);
  } finally {
    timer.mockRestore();
  }
});

it('does not attach timing or answer data when a pending lookup request loses focus', async () => {
  let complete!: (value: typeof answer) => void;
  native.askAsideLookup.mockReset().mockImplementationOnce(() => new Promise(resolve => { complete = resolve; }));
  await start();
  await confirm('Ask once');
  await act(async () => window.dispatchEvent(new Event('blur')));
  await act(async () => complete(answer));
  expect(host.querySelector('.aside-request,[data-side-answer]')).toBeNull();
  expect(host.querySelector('[role=alert]')).not.toBeNull();
  expect(native.cancelAside).toHaveBeenCalledExactlyOnceWith(request());
});
