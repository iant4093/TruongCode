// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { TurnCard } from '../components/TurnCard';
import { createTranscriptScanner } from '../lib/findDom';
import { buildTurnsFromMessages } from '../lib/ledger';
import { sessionLinkLabel } from '../lib/sessionMentions';
import { assistantMessage, MESSAGE_ID, MESSAGE_ID_2, SESSION_ID_2, userMessage } from './fixtures';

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
