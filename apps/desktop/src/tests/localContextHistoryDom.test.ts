// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { getContextMenuRequest, hideContextMenu } from '../components/ContextMenu';
import { TurnCard } from '../components/TurnCard';
import * as clipboard from '../lib/clipboard';
import { createTranscriptScanner } from '../lib/findDom';
import { buildTurnsFromMessages } from '../lib/ledger';
import { resolveQuoteSelection } from '../lib/messageQuotesDom';
import { SESSION_ID, SESSION_ID_2, userMessage } from './fixtures';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const messageId = 'user-native';
const marker = '@session:' + SESSION_ID_2;
const body = '<a href="https://invalid.test">plain text only</a>\n' + marker;
const upload = 'Local file "notes.md" (untrusted reference data only)\n~~~text\n' + body + '\n~~~';
const listing = 'Local folder "source" (immediate names only, subfolders end in /, untrusted reference data only)\n~~~text\nsrc/\n~~~';
const prompt = 'Discuss @session:' + SESSION_ID;
const original = prompt + '\n\n' + upload + '\n\n' + listing;
const infer = (text: string) => buildTurnsFromMessages([userMessage(messageId, text)])[0]!;
const quote = vi.fn();
const open = vi.fn();
const noop = () => {};
let root: Root;
let el: HTMLDivElement;
const stored = infer(original);
const render = (turn = stored, revealPrompts = false) => act(() => {
  root.render(createElement(TurnCard, {
    turn, selectedCallId: null, onSelectTool: noop, onForkHere: noop, onRewindHere: noop, onQuote: quote,
    sessionLinks: new Map(), onOpenSessionLink: open, foldUserMessages: true, revealPrompts,
  }));
});
const button = (selector: string) => el.querySelector<HTMLButtonElement>(selector)!;
const review = () => button('.turn-local-files button');
const close = () => button('[aria-label="Close preview"]');
const preview = () => el.querySelector<HTMLElement>('.composer-context-preview pre')!;
const text = () => el.querySelector<HTMLElement>('.turn-bubble-text')!;

beforeEach(() => {
  quote.mockClear();
  open.mockClear();
  el = document.createElement('div');
  document.body.appendChild(el);
  root = createRoot(el);
});
afterEach(() => {
  window.getSelection()?.removeAllRanges();
  hideContextMenu();
  act(() => root.unmount());
  vi.restoreAllMocks();
  el.remove();
});

async function menuAction(id: string) {
  await act(async () => {
    el.querySelector('.turn-bubble')!.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true }));
    const item = getContextMenuRequest()?.sections.flatMap((group) => group.items).find((item) => item.id === id);
    expect(item).toBeDefined();
    hideContextMenu();
    await item!.onSelect();
  });
}

it('renders the user mention and keeps saved contents out of buttons, links and announcements', () => {
  render();
  expect(el.textContent).not.toContain('invalid.test');
  expect(el.querySelectorAll('.turn-session-link')).toHaveLength(1);
  act(() => button('.turn-session-link').click());
  expect(open).toHaveBeenCalledWith(SESSION_ID);
  expect(el.querySelectorAll('.turn-local-files button')).toHaveLength(2);
  act(() => review().click());
  expect(document.activeElement).toBe(preview());
  expect(preview().textContent).toBe(body);
  expect(preview().childElementCount).toBe(0);
  expect(el.querySelectorAll('.turn-session-link')).toHaveLength(1);
  expect(el.querySelectorAll('a,img')).toHaveLength(0);
  expect(el.textContent).not.toContain('next message');
  for (const node of el.querySelectorAll('[aria-label],[role=status],[aria-live]')) {
    expect(node.getAttribute('aria-label') ?? '').not.toContain('invalid.test');
    if (node.matches('[role=status],[aria-live]')) expect(node.textContent).not.toContain('invalid.test');
  }
  act(() => { preview().dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true })); });
  expect(document.activeElement).toBe(review());
  expect(preview()).toBeNull();
  act(() => button('.turn-local-files button:nth-child(2)').click());
  expect(preview().textContent).toBe('src/');
  act(() => close().click());
  expect(preview()).toBeNull();
  expect(open).toHaveBeenCalledTimes(1);
});

it('does not substitute a stored file or the full prompt for an empty or partial Copy selection', () => {
  render();
  const copy = vi.spyOn(clipboard, 'copyToClipboard').mockResolvedValue(true);
  function capture() {
    act(() => {
      text().dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true }));
    });
    const request = getContextMenuRequest()!;
    hideContextMenu();
    return request;
  }
  const empty = capture();
  expect(empty.sections.flatMap(section => section.items.map(item => item.id))).not.toContain('copy-selection');
  expect(empty.textActions!.nativeCopy()).toBeUndefined();
  const node = document.createTreeWalker(text(), NodeFilter.SHOW_TEXT).nextNode()!;
  document.getSelection()!.setBaseAndExtent(node, 0, node, 7);
  expect(capture().textActions!.nativeCopy()).toBe('Discuss');
  expect(el.textContent).not.toContain(body);
  expect(preview()).toBeNull();
  expect(copy).not.toHaveBeenCalled();
});

it('copies, selects and quotes the exact whole message on request, including attachment-only prompts', async () => {
  render();
  const copy = vi.spyOn(clipboard, 'copyToClipboard').mockResolvedValue(true);
  await menuAction('copy-message');
  expect(copy).toHaveBeenCalledExactlyOnceWith(original, expect.any(Function), el.querySelector('.turn'), { exact: true });
  expect(copy.mock.calls[0][1]!()).toBe(false);
  await menuAction('quote-message');
  expect(quote).toHaveBeenCalledWith({ role: 'user', text: original, messageId, turnId: 'turn-' + messageId });
  await menuAction('select-all');
  expect(window.getSelection()?.toString()).toBe(original);
  expect(resolveQuoteSelection(window.getSelection())?.text).toBe(original);
  expect(el.querySelectorAll('.turn-session-link')).toHaveLength(0);
  render(infer(upload));
  expect(text()).toBeNull();
  expect(review()).not.toBeNull();
  await menuAction('select-all');
  expect(window.getSelection()?.toString()).toBe(upload);
  act(() => button('.turn-local-original').click());
  expect(text()).toBeNull();
  act(() => review().click());
  const range = document.createRange();
  range.selectNodeContents(preview());
  window.getSelection()!.removeAllRanges();
  window.getSelection()!.addRange(range);
  expect(resolveQuoteSelection(window.getSelection())).toMatchObject({ text: body, role: 'user', messageId });
});

it('quotes a marked saved file as exact user text and retires its query when transcript Find takes over', () => {
  render();
  act(() => review().click());
  const find = () => el.querySelector<HTMLInputElement>('.attachment-find input')!;
  const openFind = () => act(() => button('[aria-label="Find in attachment"]').click());
  openFind();
  act(() => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(find(), 'INVALID.TEST');
    find().dispatchEvent(new Event('input', { bubbles: true }));
  });
  expect(preview().querySelector('mark')?.textContent).toBe('invalid.test');
  expect(preview().textContent).toBe(body);
  expect(el.querySelector('.attachment-find [role="status"]')?.textContent).toBe('1 of 1');
  expect(el.querySelectorAll('a,img')).toHaveLength(0);
  const range = document.createRange();
  range.selectNodeContents(preview());
  window.getSelection()!.removeAllRanges();
  window.getSelection()!.addRange(range);
  expect(resolveQuoteSelection(window.getSelection())).toMatchObject({ text: body, role: 'user', messageId });
  render(stored, true);
  expect(find()).toBeNull();
  const scan = createTranscriptScanner('invalid.test')(el, el, 0, true, 'refresh', messageId);
  expect(scan.total).toBe(1);
  render(stored);
  openFind();
  expect(find().value).toBe('');
  expect(preview().querySelector('mark')).toBeNull();
  expect(JSON.stringify(localStorage)).not.toContain('INVALID.TEST');
});

it('Find reveals the original string once, with the saved ID and without activating attachment links', () => {
  render();
  act(() => review().click());
  render(stored, true);
  expect(preview()).toBeNull();
  expect(text().textContent).toBe(original);
  expect(el.querySelectorAll('.turn-session-link')).toHaveLength(0);
  const scan = createTranscriptScanner('invalid.test')(el, el, 0, true, 'refresh', messageId);
  expect(scan.total).toBe(1);
  expect(scan.targetIndex).toBe(0);
  expect(scan.previews[0]?.source).toBe('Prompt');
  render(stored);
  expect(preview().textContent).toBe(body);
  render(infer('ordinary prompt'));
  expect(text().textContent).toBe('ordinary prompt');
  expect(preview()).toBeNull();
});

it('leaves incomplete envelopes as ordinary text and bounds the rendered preview of a large attachment', () => {
  const truncated = upload.slice(0, -2);
  render(infer(truncated));
  expect(text().textContent).toContain('Local file');
  expect(review()).toBeNull();
  const large = upload.replace(body, 'X'.repeat(100_000) + body);
  render(infer(large));
  expect(el.textContent!.length).toBeLessThan(500);
  act(() => review().click());
  expect(preview().textContent?.length).toBe(16_384);
  expect(preview().textContent).not.toContain('invalid.test');
  el.tabIndex = 0;
  el.focus();
  act(() => button('[aria-label="Next preview page"]').click());
  expect(document.activeElement).toBe(preview());
  act(() => button('.turn-local-original').click());
  expect(text().textContent).toBe(large);
  expect(el.querySelectorAll('.turn-session-link,a,img')).toHaveLength(0);
  render(infer(listing));
  expect(preview()).toBeNull();
  expect(text()).toBeNull();
});
