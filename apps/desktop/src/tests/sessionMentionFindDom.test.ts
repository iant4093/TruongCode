// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { TranscriptTurns, TurnCard } from '../components/TurnCard';
import { createTranscriptScanner } from '../lib/findDom';
import { buildTurnsFromMessages, turnCopyText } from '../lib/ledger';
import { imageBudget } from '../lib/markdownImage';
import { sessionLinkLabel, sessionMentionDirectory } from '../lib/sessionMentions';
import { assistantMessage, MESSAGE_ID, MESSAGE_ID_2, SESSION_ID_2, session, userMessage } from './fixtures';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const id = SESSION_ID_2;
const token = '@session:' + id;
const turn = buildTurnsFromMessages([
  userMessage(MESSAGE_ID, 'Review ' + token + ' soon'),
  assistantMessage(MESSAGE_ID_2, [{ type: 'text', text: 'See **' + token + '** for details' }]),
])[0]!;
const open = vi.fn();
const noop = () => {};
let root: Root;
let el: HTMLDivElement;
const original = Object.getOwnPropertyDescriptor(Range.prototype, 'getBoundingClientRect');
const buttons = () => [...el.querySelectorAll<HTMLButtonElement>('button.session-link')];
const scan = (query: string) => createTranscriptScanner(query)(el, el, 0, true);
function render(title?: string) {
  const row = { id, title: title ?? '', workspacePath: '/work/private-metadata' };
  act(() => root.render(createElement(TurnCard, {
    turn, selectedCallId: null, onSelectTool: noop, onForkHere: noop, onRewindHere: noop, onQuote: noop,
    sessionLinks: new Map(title ? [[id, row]] : []), onOpenSessionLink: open, revealPrompts: true,
  })));
  for (const button of buttons()) {
    button.firstElementChild!.getBoundingClientRect = () => new DOMRect(20, 10, 200, 22);
  }
}

beforeEach(() => {
  open.mockClear();
  el = document.createElement('div');
  document.body.append(el);
  root = createRoot(el);
  Object.defineProperty(Range.prototype, 'getBoundingClientRect', {
    configurable: true, value: () => new DOMRect(20, 11, 200, 20),
  });
});
afterEach(() => {
  window.getSelection()?.removeAllRanges();
  act(() => root.unmount());
  el.remove();
  if (original) Object.defineProperty(Range.prototype, 'getBoundingClientRect', original);
  else Reflect.deleteProperty(Range.prototype, 'getBoundingClientRect');
});

it('finds both rendered titles without indexing metadata, changing selection or activating either chip', () => {
  render('Canary island');
  const chips = buttons();
  expect(chips).toHaveLength(2);
  const range = new Range();
  range.selectNodeContents(chips[0]);
  chips[0].focus();
  window.getSelection()!.removeAllRanges();
  window.getSelection()!.addRange(range);
  expect(window.getSelection()?.toString()).toBe('Canary island');
  const before = el.innerHTML;
  expect(scan('canary').previews).toEqual([
    { source: 'Prompt', index: 0, before: '', match: 'Canary', after: ' island' },
    { source: 'Reply', index: 1, before: '', match: 'Canary', after: ' island' },
  ]);
  for (const value of ['private-metadata', 'Open session:', token, id, 'See Canary', 'island soon']) {
    expect(scan(value).total).toBe(0);
  }
  expect(el.innerHTML).toBe(before);
  expect(window.getSelection()?.toString()).toBe('Canary island');
  expect(document.activeElement).toBe(chips[0]);
  expect(open).not.toHaveBeenCalled();
  act(() => { for (const chip of chips) chip.click(); });
  expect(open.mock.calls).toEqual([[id], [id]]);
});

it('keeps selected chips and target anchors intact when the query bar toggles without taking focus', () => {
  const row = { id, title: 'Canary island', workspacePath: '/work/private-metadata' };
  const child = createElement(TurnCard, {
    turn, selectedCallId: null, onSelectTool: noop, onForkHere: noop, onRewindHere: noop, onQuote: noop,
    sessionLinks: new Map([[id, row]]), onOpenSessionLink: open,
  });
  const show = (finding: boolean) => act(() => {
    root.render(createElement(TranscriptTurns, { finding, children: child }));
  });
  show(false);
  const chips = buttons();
  expect(chips).toHaveLength(2);
  chips.forEach(button => {
    button.firstElementChild!.getBoundingClientRect = () => new DOMRect(20, 10, 200, 22);
  });
  chips[1]!.focus();
  const range = new Range();
  range.selectNodeContents(chips[1]!);
  const selection = document.getSelection()!;
  selection.removeAllRanges();
  selection.addRange(range);
  const search = createTranscriptScanner('canary');
  for (const finding of [true, false, true]) {
    show(finding);
    expect(buttons()[0]).toBe(chips[0]);
    expect(buttons()[1]).toBe(chips[1]);
    expect(selection.toString()).toBe('Canary island');
    expect(document.activeElement).toBe(chips[1]);
    if (finding) {
      expect(search(el, el, 0, false, 'refresh', MESSAGE_ID).targetIndex).toBe(0);
      expect(search(el, el, 0, false, 'refresh', MESSAGE_ID_2).targetIndex).toBe(1);
      expect(search(el, el, 0, false, 'refresh', 'retired').targetIndex).toBeUndefined();
    }
  }
  expect(open).not.toHaveBeenCalled();
});

it('updates both labels on rename and never includes the clipped title tail or a fallback identifier', () => {
  const title = 'Named project ' + 'y'.repeat(42) + ' · private tail';
  render(title);
  expect(buttons().map((b) => b.textContent)).toEqual(Array(2).fill(sessionLinkLabel(id, title)));
  const search = createTranscriptScanner('Named project');
  expect(search(el, el, 0, true).total).toBe(2);
  expect(scan('private tail').total).toBe(0);
  render('Replacement name');
  expect(search(el, el, 0, true).total).toBe(0);
  expect(scan('replacement name').total).toBe(2);
  render();
  expect(scan('replacement name').total).toBe(0);
  expect(scan(sessionLinkLabel(id)).total).toBe(0);
});

function pointer(chip: HTMLButtonElement, type: string, clientX = 5, mods: MouseEventInit = {}) {
  chip.firstElementChild!.dispatchEvent(new MouseEvent(type, {
    bubbles: true, cancelable: true, clientX, clientY: 7, button: 0, detail: 1, ...mods,
  }));
}

it.each([0, 1])('accepts a deliberate press on chip %i, ignoring drag, modifiers and stale presses', index => {
  render('Initial');
  const chip = buttons()[index];
  const click = (mods: MouseEventInit = {}) => pointer(chip, 'click', 5, mods);
  for (const modifiers of [{ ctrlKey: true }, { altKey: true }, { shiftKey: true }, { metaKey: true }]) {
    pointer(chip, 'pointerdown', 5, modifiers);
    pointer(chip, 'pointerup');
    click();
    pointer(chip, 'pointerdown');
    pointer(chip, 'pointerup');
    click(modifiers);
  }
  pointer(chip, 'pointerdown');
  pointer(chip, 'pointermove', 34, { buttons: 1 });
  pointer(chip, 'pointerup');
  click();
  pointer(chip, 'pointerdown');
  pointer(chip, 'pointercancel');
  pointer(chip, 'pointerup');
  click();
  pointer(chip, 'pointerdown');
  const range = document.createRange();
  range.selectNodeContents(chip);
  window.getSelection()!.addRange(range);
  pointer(chip, 'pointerup');
  click();
  expect(window.getSelection()?.toString()).toBe('Initial');
  window.getSelection()!.removeAllRanges();
  pointer(chip, 'pointerdown');
  render('Renamed');
  const updated = buttons()[index];
  pointer(updated, 'pointerup');
  pointer(updated, 'click');
  expect(open).not.toHaveBeenCalled();
  pointer(updated, 'pointerdown');
  pointer(updated, 'pointerup');
  pointer(updated, 'click');
  expect(open.mock.calls).toEqual([[id]]);
  updated.firstElementChild!.textContent = 'Wrong target';
  updated.click();
  expect(open).toHaveBeenCalledTimes(1);
});

it('keeps assisted and normal keyboard activation without accepting stale Space, held keys or IME', () => {
  render('Old title');
  const press = (chip: HTMLButtonElement, options: KeyboardEventInit = {}) =>
    chip.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true, ...options }));
  const [chip] = buttons();
  chip.focus();
  press(chip, { key: ' ' });
  render('New title');
  const [current] = buttons();
  current.click();
  expect(open).not.toHaveBeenCalled();
  for (const options of [{ repeat: true }, { isComposing: true }, { shiftKey: true }]) {
    expect(press(current, options)).toBe(false);
  }
  expect(press(current)).toBe(true);
  current.click();
  buttons()[1].click();
  expect(open.mock.calls).toEqual([[id], [id]]);
});

function siblingReply() {
  const workspace = 'C:/work/Chat';
  const current = vi.fn(() => true);
  const file = vi.fn();
  const chat = session();
  const peer = session({ id, title: 'Sibling review' });
  const board = { activeSession: chat, sessions: [chat, peer], workspacePath: workspace };
  const text = 'Compare ' + id + ', \x60' + id + '\x60 or \x60' + token + '\x60.';
  const reply = buildTurnsFromMessages([
    userMessage(MESSAGE_ID, 'Literal ' + id),
    assistantMessage(MESSAGE_ID_2, [{ type: 'text', text }]),
  ])[0]!;
  function show({ hidden = false, pending = false, inactive = false, other = false } = {}) {
    const sessionLinks = sessionMentionDirectory(board, null, chat.id, hidden ? [id] : [], [], []);
    const navigation = { workspace: other ? '/other' : workspace, sessionId: chat.id,
      pictures: inactive ? undefined : { budget: imageBudget(), current }, open: file };
    act(() => root.render(createElement(TurnCard, {
      turn: pending ? { ...reply, status: 'streaming' } : reply,
      selectedCallId: null, onSelectTool: noop, onForkHere: noop, onRewindHere: noop, onQuote: noop,
      sessionLinks, navigation, onOpenSessionLink: open, revealPrompts: true,
    })));
    for (const button of buttons()) {
      button.firstElementChild!.getBoundingClientRect = () => new DOMRect(20, 10, 200, 22);
    }
  }
  show();
  return { reply, current, file, text, peer, show };
}

it('shows sibling references in completed replies, preserves original text and finds visible titles only', () => {
  const { reply, current, file, text, peer, show } = siblingReply();
  const chips = buttons();
  expect(chips.map(chip => chip.dataset.sessionRaw)).toEqual([id, '\x60' + id + '\x60', '\x60' + token + '\x60']);
  expect(el.querySelector('.turn-bubble')?.textContent).toContain('Literal ' + id);
  expect(scan(peer.title).previews.map(row => row.source)).toEqual(['Reply', 'Reply', 'Reply']);
  expect(scan(token).total).toBe(0);
  expect(turnCopyText(reply)).toBe(text);
  expect(current).not.toHaveBeenCalled();
  expect(open).not.toHaveBeenCalled();
  act(() => { for (const chip of chips) chip.click(); });
  expect(current).toHaveBeenCalledTimes(3);
  expect(open.mock.calls).toEqual([[id], [id], [id]]);
  expect(file).not.toHaveBeenCalled();
  open.mockClear();
  for (const mode of [{ hidden: true }, { pending: true }, { inactive: true }, { other: true }]) {
    show(mode);
    expect(buttons()).toHaveLength(0);
    act(() => chips[0].click());
    expect(open).not.toHaveBeenCalled();
  }
});

it('binds each reference to the live statement and target, rejecting stale or copied markup', () => {
  const { reply, current, file, peer, show } = siblingReply();
  const [chip, second, third] = buttons();
  const clone = chip.cloneNode(true) as HTMLButtonElement;
  chip.after(clone);
  act(() => clone.click());
  chip.dataset.sessionRaw = token;
  act(() => chip.click());
  second.firstElementChild!.textContent = 'Other chat';
  act(() => second.click());
  current.mockReturnValue(false);
  act(() => third.click());
  current.mockReturnValue(true);
  peer.created_at++;
  act(() => third.click());
  expect(open).not.toHaveBeenCalled();
  show();
  expect(third.isConnected).toBe(false);
  act(() => third.click());
  expect(open).not.toHaveBeenCalled();
  act(() => buttons()[0].click());
  expect(open.mock.calls).toEqual([[id]]);
  open.mockClear();
  const block = reply.blocks[0];
  if (block.kind !== 'text') throw new Error('Expected a completed text block');
  block.text += ' changed';
  act(() => buttons()[0].click());
  expect(open).not.toHaveBeenCalled();
  expect(file).not.toHaveBeenCalled();
});
