// @vitest-environment jsdom
import { act, createElement, StrictMode } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { getContextMenuRequest, hideContextMenu } from '../components/ContextMenu';
import { SideQuestionDialog } from '../components/SideQuestionDialog';
import type { AsideKey, AsideSummary, SavedAside } from '../contract';
import { asideTarget, type SideQuestion } from '../lib/sideQuestion';
import { stateFromSnapshot } from '../lib/workbench';
import { SESSION_ID_2, snapshot } from './fixtures';

const host = vi.hoisted(() => ({
  list: vi.fn(), open: vi.fn(), keep: vi.fn(), remove: vi.fn(), prepare: vi.fn(),
  ask: vi.fn(), cancel: vi.fn(), close: vi.fn(),
}));
vi.mock('../contract', async original => ({
  ...await original<typeof import('../contract')>(),
  listAsideThreads: host.list, openAsideThread: host.open, saveAsideThread: host.keep, deleteAsideThread: host.remove,
  prepareAside: host.prepare, askAside: host.ask, cancelAside: host.cancel,
}));

const target = asideTarget(stateFromSnapshot(snapshot()))!;
const original: SideQuestion = { target, anchor: null, generation: 1, tab: 'tab', question: '' };
const key: AsideKey = { id: crypto.randomUUID(), revision: crypto.randomUUID() };
const advanced = { ...key, revision: crypto.randomUUID() };
const row: AsideSummary = { key, updated_at: 1234567, count: 1, first_question: 'PRIVATE <a>first</a>' };
const pair = { question: row.first_question!, answer: 'PRIVATE <img src="file:///hidden">' };
const opened: SavedAside = {
  key, session_id: target.chat.session_id, review_id: crypto.randomUUID(), exchanges: [pair],
};
const nonce = crypto.randomUUID();
const question = 'PRIVATE follow up';
const answer = 'PRIVATE answer';
const preview = (pairs = [pair]) => ({
  review_id: nonce, session_id: target.chat.session_id, provider: target.provider, model: target.chat.model,
  input_cost_per_mtok: 1, output_cost_per_mtok: 2, output_limit: 512,
  exchanges: pairs.length, excerpts: 0,
  body: 'Side question: ' + JSON.stringify(question) + (pairs.length ?
    '\n\nPrevious side exchanges, oldest first:' + pairs.map(p =>
      '\nuser: ' + JSON.stringify(p.question) + '\nassistant: ' + JSON.stringify(p.answer)).join('') : ''),
});

let root: Root, panel: HTMLDivElement, current: boolean;
function button(name: string) {
  const found = Array.from(panel.querySelectorAll('button')).find(node =>
    node.textContent === name || node.getAttribute('aria-label') === name);
  if (!found) throw new Error('Missing button ' + name);
  return found;
}
const click = (name: string) => act(async () => button(name).click());
const first = () => panel.querySelector<HTMLButtonElement>('[data-saved-row]')!;
const open = () => act(async () => first().click());
const field = () => panel.querySelector<HTMLTextAreaElement>('textarea')!;
const enter = (value: string) => act(async () => {
  Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(field(), value);
  field().dispatchEvent(new Event('input', { bubbles: true }));
});
const escape = () => act(async () => {
  window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', cancelable: true }));
});
const ctrlD = (init: KeyboardEventInit = {}) => act(async () => {
  first().dispatchEvent(new KeyboardEvent('keydown', { bubbles: true, key: 'd', ctrlKey: true, cancelable: true, ...init }));
});
const mount = (session = original) => act(async () => root.render(createElement(StrictMode, null,
  createElement(SideQuestionDialog, { session, current: () => current, onClose: host.close }))));
function pending<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>(finish => { resolve = finish; });
  return { resolve, promise };
}

beforeEach(async () => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  current = true;
  for (const fn of Object.values(host)) fn.mockReset();
  host.list.mockResolvedValue([row]);
  host.open.mockResolvedValue(opened);
  host.keep.mockResolvedValue(advanced);
  host.prepare.mockResolvedValue(preview());
  host.ask.mockResolvedValue(answer);
  host.cancel.mockResolvedValue(true);
  host.remove.mockResolvedValue(undefined);
  panel = document.createElement('div');
  document.body.append(panel);
  root = createRoot(panel);
  await mount();
});
afterEach(() => {
  act(() => root.unmount());
  expect(JSON.stringify(localStorage)).not.toContain('PRIVATE');
  for (const fn of [host.open, host.list, host.keep, host.remove, host.cancel]) {
    expect(JSON.stringify(fn.mock.calls)).not.toContain('PRIVATE');
  }
  panel.remove();
  hideContextMenu();
  document.getSelection()?.removeAllRanges();
  vi.unstubAllGlobals();
});

it('preserves the prefilled draft on Back and accepts the exact selected native copy only on confirmation', async () => {
  await mount({ ...original, generation: 2, question });
  const include = () => panel.querySelector<HTMLInputElement>('input[type=checkbox]')!;
  await act(async () => include().click());
  expect(host.list).not.toHaveBeenCalled();
  await click('Saved');
  expect(host.list).toHaveBeenCalledExactlyOnceWith(target);
  expect(document.activeElement).toBe(first());
  expect(panel.querySelector('a')).toBeNull();
  await open();
  expect(host.open).not.toHaveBeenCalled();
  await escape();
  expect(document.activeElement).toBe(first());
  await click('Back');
  expect(document.activeElement).toBe(field());
  expect(field().value).toBe(question);
  expect(include().checked).toBe(true);
  await click('Saved');
  await open();
  await click('Discard and open');
  expect(host.open).toHaveBeenCalledExactlyOnceWith(expect.any(String), target, key);
  expect(panel.querySelector('pre')?.textContent).toBe(pair.answer);
  expect(panel.querySelector('img,a')).toBeNull();
  expect(panel.textContent).not.toContain(question);
  expect(panel.textContent).not.toContain('Review update');
  expect(host.ask).not.toHaveBeenCalled();
  expect(host.keep).not.toHaveBeenCalled();
  await click('New question');
  expect(host.cancel).toHaveBeenCalledExactlyOnceWith(host.open.mock.calls[0][0]);
  expect(field().value).toBe('');
  expect(include().checked).toBe(false);
});

it('reviews the last six complete pairs, replaces only the selected revision and retains its successor', async () => {
  const exchanges = [pair, ...Array.from({ length: 5 }, (_, i) =>
    ({ question: 'PRIVATE Q' + i, answer: 'PRIVATE A' + i }))];
  host.list.mockResolvedValue([{ ...row, count: 6 }]);
  host.open.mockResolvedValue({ ...opened, exchanges });
  host.prepare.mockResolvedValueOnce(preview(exchanges));
  await click('Saved');
  await open();
  for (const p of exchanges) {
    expect(panel.textContent).toContain(p.question);
    expect(panel.textContent).toContain(p.answer);
  }
  await click('Follow up');
  await enter(question);
  await click('Review request');
  const request = host.prepare.mock.calls[0][0];
  expect(host.prepare).toHaveBeenCalledExactlyOnceWith(request, target, question, false,
    { kind: 'follow', request_id: host.open.mock.calls[0][0], review_id: opened.review_id });
  expect(host.ask).not.toHaveBeenCalled();
  await click('Ask once');
  await click('Review update');
  expect(host.keep).not.toHaveBeenCalled();
  expect(panel.textContent).toContain('replaces the previous local copy');
  expect(panel.textContent).not.toContain(pair.question);
  expect(panel.textContent).not.toContain(pair.answer);
  const rows = Array.from(panel.querySelectorAll('.aside-save-pairs li'));
  expect(rows.map(el => ({ question: el.querySelector('p')!.textContent, answer: el.querySelector('pre')!.textContent })))
    .toEqual([...exchanges.slice(1), { question, answer }]);
  await click('Cancel');
  expect(host.keep).not.toHaveBeenCalled();
  await click('Review update');
  const write = pending<AsideKey>();
  host.keep.mockReturnValueOnce(write.promise);
  await act(async () => { const b = button('Replace saved copy'); b.click(); b.click(); });
  expect(host.keep).toHaveBeenCalledExactlyOnceWith(target, { kind: 'follow', request_id: request, review_id: nonce }, key);
  await escape();
  expect(host.close).not.toHaveBeenCalled();
  await act(async () => write.resolve(advanced));
  expect(panel.textContent).toContain('Saved on this device');
  expect(panel.textContent).not.toContain('Review update');
  await click('Follow up');
  await enter(question);
  host.prepare.mockResolvedValueOnce(preview([{ question, answer }]));
  await click('Review request');
  await click('Ask once');
  await click('Review update');
  host.keep.mockResolvedValueOnce({ ...advanced, revision: crypto.randomUUID() });
  await click('Replace saved copy');
  expect(host.keep.mock.calls[1][2]).toEqual(advanced);
});

it('supports reviewed deletion by shortcut or button, including hidden titles and duplicate activation', async () => {
  host.list.mockResolvedValue([{ ...row, first_question: null }]);
  await click('Saved');
  expect(first().textContent).toContain('Question hidden');
  for (const init of [{ repeat: true }, { isComposing: true }, { altKey: true }, { metaKey: true }, { shiftKey: true }]) {
    await ctrlD(init);
    expect(panel.textContent).not.toContain('Delete copy');
  }
  await ctrlD();
  expect(host.remove).not.toHaveBeenCalled();
  expect(panel.textContent).toContain('cannot be undone');
  await escape();
  expect(document.activeElement).toBe(first());
  await click('Delete saved question 1');
  await act(async () => { const b = button('Delete copy'); b.click(); b.click(); });
  expect(host.remove).toHaveBeenCalledExactlyOnceWith(target, key);
  expect(panel.textContent).toContain('No saved questions');
  expect(host.open).not.toHaveBeenCalled();
  expect(host.ask).not.toHaveBeenCalled();
  await escape();
  expect(document.activeElement).toBe(field());
});

it('drops a delayed open after switching chats and keeps the new receipt independent', async () => {
  const late = pending<SavedAside>();
  host.open.mockReturnValueOnce(late.promise);
  await click('Saved');
  await open();
  const old = host.open.mock.calls[0][0];
  const other = { ...target, chat: { ...target.chat, session_id: SESSION_ID_2 } };
  await mount({ ...original, generation: 2, target: other });
  expect(host.cancel).toHaveBeenCalledExactlyOnceWith(old);
  host.open.mockResolvedValueOnce({ ...opened, session_id: SESSION_ID_2 });
  await click('Saved');
  await open();
  const fresh = host.open.mock.calls[1][0];
  expect(fresh).not.toBe(old);
  await act(async () => late.resolve({ ...opened, exchanges: [{ ...pair, answer: 'PRIVATE stale' }] }));
  expect(panel.textContent).not.toContain('PRIVATE stale');
  expect(host.cancel.mock.calls).toEqual([[old], [old]]);
  await click('Follow up');
  await enter(question);
  host.prepare.mockResolvedValueOnce({ ...preview(), session_id: SESSION_ID_2 });
  await click('Review request');
  expect(host.prepare.mock.calls[0][4]).toEqual({ kind: 'follow', request_id: fresh, review_id: opened.review_id });
});

it('hides malformed list, wrong-owner and raw native responses, preserving the prior draft', async () => {
  await enter(question);
  host.list.mockResolvedValueOnce([row, { ...row, first_question: 'PRIVATE hidden\u202e' }]);
  await click('Saved');
  expect(panel.textContent).not.toContain('PRIVATE');
  expect(host.open).not.toHaveBeenCalled();
  await click('Refresh');
  host.open.mockResolvedValueOnce({ ...opened, session_id: SESSION_ID_2 });
  await open();
  await click('Discard and open');
  expect(host.cancel).toHaveBeenCalledExactlyOnceWith(host.open.mock.calls[0][0]);
  expect(panel.textContent).not.toContain(pair.answer);
  host.remove.mockRejectedValueOnce('PRIVATE raw error');
  await ctrlD();
  await click('Delete copy');
  expect(panel.textContent).not.toContain('PRIVATE raw error');
  expect(panel.textContent).toContain('Refresh the list');
  await click('Back');
  expect(field().value).toBe(question);
});

it('reviews a whole exchange list at fractional zoom without saving until the user confirms', async () => {
  host.prepare.mockResolvedValueOnce(preview([]));
  await enter(question);
  await click('Review request');
  await click('Ask once');
  await click('Review save');
  const node = panel.querySelector<HTMLElement>('.aside-body')!;
  Object.defineProperties(node, {
    currentCSSZoom: { value: 1.2 }, clientHeight: { value: 100 }, scrollHeight: { value: 650 },
  });
  node.getBoundingClientRect = () => new DOMRect(0, 120, 480, 120);
  node.querySelector('ol')!.getBoundingClientRect = () => new DOMRect(10, 20, 454, 208);
  node.scrollTop = 548;
  act(() => { node.dispatchEvent(new Event('scroll')); });
  expect(button('Scroll to review').disabled).toBe(true);
  node.scrollTop = 548.5;
  act(() => { node.dispatchEvent(new Event('scroll')); });
  expect(button('Save locally').disabled).toBe(false);
  expect(host.keep).not.toHaveBeenCalled();
  await click('Save locally');
  expect(host.keep).toHaveBeenCalledOnce();
});

it('requires a complete scroll and a current answer before saving, including after review cancellation', async () => {
  host.prepare.mockResolvedValueOnce(preview([]));
  await enter(question);
  await click('Review request');
  await click('Ask once');
  await click('Review save');
  const body = panel.querySelector<HTMLElement>('.aside-body')!;
  Object.defineProperties(body, { scrollHeight: { value: 900 }, clientHeight: { value: 300 } });
  act(() => { body.dispatchEvent(new Event('scroll')); });
  expect(button('Scroll to review').disabled).toBe(true);
  await click('Scroll to review');
  expect(host.keep).not.toHaveBeenCalled();
  body.scrollTop = 600;
  act(() => { body.dispatchEvent(new Event('scroll')); });
  current = false;
  await click('Save locally');
  current = true;
  await act(async () => {
    const save = button('Save locally');
    button('Cancel').click();
    save.click();
  });
  expect(host.keep).not.toHaveBeenCalled();
  expect(host.cancel).not.toHaveBeenCalled();
  expect(panel.querySelector('pre')!.textContent).toBe(answer);
  await click('Review save');
  const late = pending<AsideKey>();
  host.keep.mockReturnValueOnce(late.promise);
  await click('Save locally');
  expect(host.keep).toHaveBeenCalledExactlyOnceWith(target,
    { kind: 'follow', request_id: host.prepare.mock.calls[0][0], review_id: nonce }, null);
  await mount({ ...original, generation: 2, tab: 'new' });
  await act(async () => late.resolve(key));
  expect(panel.textContent).not.toContain('Saved on this device');
  expect(panel.textContent).not.toContain('PRIVATE');
  expect(host.cancel).toHaveBeenCalledExactlyOnceWith(host.prepare.mock.calls[0][0]);
});

it('rejects stale removal, malformed revision replies and an independent retry overwriting the saved copy', async () => {
  await click('Saved');
  await ctrlD();
  await act(async () => {
    const remove = button('Delete copy');
    button('Cancel').click();
    remove.click();
  });
  expect(host.remove).not.toHaveBeenCalled();
  await open();
  await click('Follow up');
  await enter(question);
  await click('Review request');
  await click('Ask once');
  await click('Review update');
  host.keep.mockResolvedValueOnce(key);
  await click('Replace saved copy');
  expect(panel.textContent).toContain('Couldn’t confirm');
  await click('Cancel');
  expect(button('Review update')).toBeTruthy();
  host.prepare.mockResolvedValueOnce(preview([]));
  await click('Retry');
  expect(host.prepare.mock.calls[1][4]).toEqual({ kind: 'new' });
  await click('Ask once');
  await click('Review save');
  await click('Save locally');
  expect(host.keep.mock.calls.map(call => call[2])).toEqual([key, null]);
});

it('drops a late list on Back and revokes only a cancelled open when another copy is viewed', async () => {
  const lateList = pending<AsideSummary[]>();
  host.list.mockReturnValueOnce(lateList.promise);
  await click('Saved');
  await escape();
  await act(async () => lateList.resolve([row]));
  expect(panel.textContent).not.toContain('PRIVATE');
  const old = pending<SavedAside>();
  host.open.mockReturnValueOnce(old.promise);
  await click('Saved');
  await open();
  await click('Cancel');
  expect(host.cancel).toHaveBeenCalledExactlyOnceWith(host.open.mock.calls[0][0]);
  await open();
  await act(async () => old.resolve({ ...opened, exchanges: [{ ...pair, answer: 'PRIVATE old' }] }));
  expect(panel.querySelector('pre')!.textContent).toBe(pair.answer);
  expect(host.cancel.mock.calls.map(call => call[0])).toEqual([host.open.mock.calls[0][0], host.open.mock.calls[0][0]]);
});

it('separates visible saved answers, formats each independently and shows original bytes at save review', async () => {
  const exchanges = [
    { ...pair, answer: 'PRIVATE **older**\n\n![preview](https://example.invalid/never.png)' },
    { question: 'PRIVATE second', answer: '## PRIVATE latest\n\n1. One\n2. Two\n' },
  ];
  host.list.mockResolvedValueOnce([{ ...row, count: 2 }]);
  host.open.mockResolvedValueOnce({ ...opened, exchanges });
  host.prepare.mockResolvedValueOnce(preview(exchanges));
  await click('Saved');
  await open();
  const previous = () => panel.querySelector<HTMLElement>('[aria-label="Previous answer 1"]')!;
  const latest = () => panel.querySelector<HTMLElement>('[aria-label="Side answer"]')!;
  expect(previous().querySelector('strong')!.textContent).toBe('older');
  expect(latest().querySelectorAll('li')).toHaveLength(2);
  expect(panel.querySelector('img,a,[src]')).toBeNull();
  previous().focus();
  previous().dispatchEvent(new KeyboardEvent('keydown', { key: 'a', ctrlKey: true, bubbles: true, cancelable: true }));
  expect(document.getSelection()?.toString()).toBe(previous().textContent);
  expect(document.getSelection()?.toString()).not.toContain('latest');
  await act(async () => panel.querySelector<HTMLButtonElement>('#aside-previous button[aria-controls]')!.click());
  expect(document.activeElement).toBe(previous());
  expect(previous().textContent).toBe(exchanges[0].answer);
  expect(latest().querySelector('h5')!.textContent).toBe('PRIVATE latest');
  await click('Hide previous exchanges (1)');
  expect(previous()).toBeNull();
  expect(document.getSelection()?.isCollapsed).toBe(true);
  await click('Follow up');
  await enter(question);
  await click('Review request');
  expect(panel.querySelector('pre')?.textContent).toBe(preview(exchanges).body);
  expect(panel.querySelector('.side-answer')).toBeNull();
  await click('Ask once');
  await click('Review update');
  expect(Array.from(panel.querySelectorAll('.aside-save-pairs pre'), n => n.textContent))
    .toEqual([...exchanges.map(p => p.answer), answer]);
  expect(panel.querySelector('.side-answer')).toBeNull();
  expect(host.keep).not.toHaveBeenCalled();
  expect(host.ask).toHaveBeenCalledOnce();
});

it('jumps across six saved replies without opening another receipt, changing view or keeping stale controls', async () => {
  const exchanges = Array.from({ length: 6 }, (_, i) => ({
    question: i ? 'PRIVATE question ' + i : pair.question, answer: '## PRIVATE answer ' + i + '\n\n' + 'Long response.\n'.repeat(240),
  }));
  host.list.mockResolvedValueOnce([{ ...row, count: 6 }]);
  host.open.mockResolvedValueOnce({ ...opened, exchanges });
  await click('Saved');
  await open();
  const nav = panel.querySelector('nav[aria-label="Side answers"]')!;
  expect(nav.querySelectorAll('.aside-jumps button')).toHaveLength(6);
  expect(nav.textContent).not.toContain('PRIVATE');
  const frame = panel.querySelector<HTMLElement>('.aside-body')!;
  Object.defineProperties(frame, { currentCSSZoom: { value: 1.2 }, clientHeight: { value: 300 } });
  frame.getBoundingClientRect = () => new DOMRect(0, 120, 480, 360);
  for (const index of [5, 1, 4, 2, 3]) {
    const region = panel.querySelector<HTMLElement>('[aria-label="Previous answer ' + index + '"]')!;
    frame.scrollTop = 0;
    region.getBoundingClientRect = () => new DOMRect(0, 120 + index * 12000, 480, 12000);
    await click('Jump to previous answer ' + index);
    expect(document.activeElement).toBe(region);
    expect(region.textContent).toContain('PRIVATE answer ' + (index - 1));
    expect(frame.scrollTop).toBe(index * 10000 - 108);
  }
  await click('Jump to latest answer');
  expect(document.activeElement).toBe(panel.querySelector('[aria-label="Side answer"]'));
  await click('Hide previous exchanges (5)');
  expect(frame.scrollTop).toBe(0);
  expect(nav.querySelector('.aside-jumps')).toBeNull();
  await click('Show previous exchanges (5)');
  const stale = button('Jump to previous answer 2');
  await mount({ ...original, generation: 2 });
  expect(stale.isConnected).toBe(false);
  await act(async () => stale.click());
  expect(document.activeElement).toBe(field());
  expect(panel.querySelector('.aside-navigation')).toBeNull();
  expect(panel.textContent).not.toContain('PRIVATE');
  expect(host.open).toHaveBeenCalledOnce();
  expect(host.cancel).toHaveBeenCalledExactlyOnceWith(host.open.mock.calls[0][0]);
  for (const fn of [host.ask, host.keep, host.prepare, host.remove]) expect(fn).not.toHaveBeenCalled();
});

it('keeps save review selection on just one literal answer and discards menu intent on cancel', async () => {
  host.ask.mockResolvedValueOnce('PRIVATE **exact**\n\n' + answer + '  ');
  await click('Saved');
  await open();
  await click('Follow up');
  await enter(question);
  await click('Review request');
  await click('Ask once');
  await click('Review update');
  const [first, second] = panel.querySelectorAll<HTMLPreElement>('.aside-save-pairs pre');
  expect(first.tabIndex).toBe(0);
  expect(second.tabIndex).toBe(0);
  expect(second.childNodes).toHaveLength(1);
  expect(second.querySelector('strong')).toBeNull();
  expect(second.textContent).toBe('PRIVATE **exact**\n\n' + answer + '  ');
  for (const control of panel.querySelectorAll('button')) expect(control.getAttribute('tabindex')).toBe('0');
  const selected = document.getSelection()!;
  selected.selectAllChildren(first);
  second.focus();
  second.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true }));
  const request = getContextMenuRequest()!;
  expect(request.anchor).toBe(second);
  expect(request.sections[0].items[0].enabled).toBe(false);
  hideContextMenu();
  await act(async () => request.sections[0].items[1].onSelect());
  expect(document.activeElement).toBe(second);
  expect(selected.toString()).toBe(second.textContent);
  expect(selected.toString()).not.toContain(pair.answer);
  second.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true }));
  const old = getContextMenuRequest()!;
  hideContextMenu();
  expect(old.textActions!.nativeCopy()).toBe(second.textContent);
  await escape();
  expect(selected.isCollapsed).toBe(true);
  expect(old.textActions!.nativeCopy()).toBeUndefined();
  expect(panel.querySelector('[data-aside=answer]')).toBeTruthy();
  expect(host.keep).not.toHaveBeenCalled();
  expect(host.remove).not.toHaveBeenCalled();
});

it('keeps each visible saved question independently selectable without introducing a save action', async () => {
  const source = '  أين المشروع؟ \n<strong>PRIVATE</strong>  ';
  host.list.mockResolvedValueOnce([{ ...row, first_question: source }]);
  host.open.mockResolvedValueOnce({ ...opened, exchanges: [{ ...pair, question: source }] });
  await click('Saved');
  expect(first().querySelector('span')!.dir).toBe('auto');
  await open();
  const visible = panel.querySelector<HTMLElement>('.aside-prompt')!;
  expect(visible.dir).toBe('auto');
  expect(visible.textContent).toBe(source);
  expect(visible.querySelector('strong')).toBeNull();
  await click('Follow up');
  await enter(question);
  host.prepare.mockResolvedValueOnce(preview([{ ...pair, question: source }]));
  await click('Review request');
  await click('Ask once');
  await click('Review update');
  const rows = panel.querySelectorAll<HTMLElement>('.aside-save-pairs .aside-prompt');
  expect(Array.from(rows, node => node.textContent)).toEqual([source, question]);
  expect(panel.querySelector('[aria-label="Copy question"]')).toBeNull();
  for (const row of rows) {
    expect(row.dir).toBe('auto');
    expect(row.tabIndex).toBe(-1);
    row.focus();
    document.getSelection()!.selectAllChildren(row);
    row.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true }));
    const menu = getContextMenuRequest()!;
    expect(menu.anchor).toBe(row);
    hideContextMenu();
    expect(menu.textActions!.nativeCopy()).toBe(row.textContent);
  }
  await escape();
  expect(document.getSelection()!.isCollapsed).toBe(true);
  expect(host.keep).not.toHaveBeenCalled();
  expect(host.remove).not.toHaveBeenCalled();
});

it('never infers model or duration for loaded exchanges, including an identical restored live answer', async () => {
  await click('Saved');
  await open();
  expect(panel.querySelector('.aside-request')).toBeNull();
  await click('Follow up');
  await enter(question);
  await click('Review request');
  await click('Ask once');
  await click('Show previous exchanges (1)');
  expect(panel.querySelectorAll('.aside-request')).toHaveLength(1);
  expect(panel.querySelector('#aside-previous .aside-request')).toBeNull();
  await click('Review update');
  expect(panel.querySelector('.aside-request')).toBeNull();
  await click('Replace saved copy');
  expect(panel.querySelectorAll('.aside-request')).toHaveLength(1);
  expect(host.keep).toHaveBeenCalledExactlyOnceWith(target, {
    kind: 'follow', request_id: host.prepare.mock.calls[0][0], review_id: nonce,
  }, key);
  host.list.mockResolvedValueOnce([{ ...row, key: advanced, count: 2 }]);
  host.open.mockResolvedValueOnce({ ...opened, key: advanced, exchanges: [pair, { question, answer }] });
  await click('New question');
  await click('Saved');
  await open();
  expect(panel.querySelectorAll('[data-side-answer]')).toHaveLength(2);
  expect(panel.querySelector('.aside-request')).toBeNull();
});
