// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { getContextMenuRequest, hideContextMenu } from '../components/ContextMenu';
import { TurnCard } from '../components/TurnCard';
import * as clipboard from '../lib/clipboard';
import { buildTurnsFromMessages } from '../lib/ledger';
import { composePromptWithQuotes, type MessageQuote } from '../lib/messageQuotes';
import { MESSAGE_ID, SESSION_ID_2, userMessage } from './fixtures';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const lines = Array.from({ length: 20 }, (_, i) => 'Evidence line ' + i).join('\n');
const note = 'Remember  this.\n\nAnd this.';
const words = 'Act on my request.';
const passage: MessageQuote = {
  text: lines, comment: note, role: 'assistant', id: 'example', turnId: 'first', messageId: null,
};
const raw = composePromptWithQuotes(words, [passage]);
const folds = { restore: vi.fn((): Promise<boolean> | null => null), change: vi.fn() };
const open = vi.fn();
const quote = vi.fn();
const noop = () => {};
const bubble = () => el.querySelector<HTMLElement>('.turn-bubble-text')!;
const toggle = () => el.querySelector<HTMLButtonElement>('.turn-fold-toggle')!;
let root: Root;
let el: HTMLElement;

beforeEach(() => {
  vi.clearAllMocks();
  el = document.createElement('div');
  document.body.append(el);
  root = createRoot(el);
});
afterEach(() => {
  act(() => { hideContextMenu(); root.unmount(); });
  el.remove();
  document.getSelection()?.removeAllRanges();
  vi.restoreAllMocks();
});

function show(text = raw, revealPrompts = false, foldUserMessages = true) {
  const turn = buildTurnsFromMessages([userMessage(MESSAGE_ID, text)])[0]!;
  act(() => root.render(createElement(TurnCard, {
    turn, selectedCallId: null, onSelectTool: noop, onForkHere: noop, onRewindHere: noop, onQuote: quote,
    sessionLinks: new Map(), onOpenSessionLink: open, foldUserMessages, revealPrompts, promptFolds: folds,
  })));
}
async function menu(id: string) {
  await act(async () => {
    bubble().dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true }));
    const action = getContextMenuRequest()?.sections.flatMap(section => section.items).find(item => item.id === id);
    expect(action).toBeDefined();
    hideContextMenu();
    await action!.onSelect();
  });
}

it('folds the quoted span alone and keeps every plain word in the original order', () => {
  show();
  const compact = bubble().textContent!;
  expect(compact).toBe(raw.slice(0, raw.indexOf('\n> Evidence line 3')) + '\n\n' + note + '\n\n' + words);
  expect(bubble().querySelectorAll('.turn-prompt-quote[data-excerpt]')).toHaveLength(1);
  const button = toggle();
  expect(button.getAttribute('aria-controls')).toBe(bubble().id);
  expect(button.getAttribute('aria-expanded')).toBe('false');
  button.focus();
  act(() => button.click());
  expect(document.activeElement).toBe(button);
  expect(button.getAttribute('aria-expanded')).toBe('true');
  expect(bubble().textContent).toBe(raw);
  act(() => button.click());
  expect(document.activeElement).toBe(button);
  expect(bubble().textContent).toBe(compact);
  expect(folds.change.mock.calls.map(([, expanded]) => expanded)).toEqual([true, false]);
});

it('find and disabled folding always show the complete original, without changing manual fold memory', () => {
  show();
  show(raw, true);
  expect(bubble().textContent).toBe(raw);
  expect(bubble().dataset.findMessageId).toBe(MESSAGE_ID);
  expect(toggle()).toBeNull();
  show();
  expect(bubble().textContent).not.toContain('Evidence line 19');
  show(raw, false, false);
  expect(toggle()).toBeNull();
  expect(bubble().textContent).toBe(raw);
  expect(folds.change).not.toHaveBeenCalled();
});

it('does not turn quoted text or truncated fragments into links or active markup', () => {
  const token = '@session:' + SESSION_ID_2;
  const content = composePromptWithQuotes('Plain text ' + token, [{
    ...passage, text: '<a href="https://invalid.test/">example</a>\n' + token + '\n' + lines,
  }]);
  show(content);
  expect(bubble().textContent).toContain('<a href="https://invalid.test/">example</a>');
  expect(bubble().textContent).toContain(token);
  expect(bubble().querySelector('a,button,.turn-session-link,svg,img')).toBeNull();
  act(() => bubble().querySelector<HTMLElement>('[data-excerpt]')!.click());
  expect(open).not.toHaveBeenCalled();
  expect(toggle().getAttribute('aria-expanded')).toBe('false');
});

it('retains exact raw copy and Select all, and applies ordinary quote normalization to the whole prompt', async () => {
  show();
  const copy = vi.spyOn(clipboard, 'copyToClipboard').mockResolvedValue(true);
  await menu('copy-message');
  expect(copy).toHaveBeenCalledWith(raw);
  await menu('quote-message');
  expect(quote).toHaveBeenCalledWith({
    messageId: MESSAGE_ID, turnId: 'turn-' + MESSAGE_ID, role: 'user',
    text: raw.replace('Remember  this.', 'Remember this.'),
  });
  await menu('select-all');
  expect(document.getSelection()?.toString()).toBe(raw);
  expect(bubble().textContent).toBe(raw);
  expect(folds.change).not.toHaveBeenCalled();
});

it('cannot surface stored attachment contents in the summary or an expanded visible prompt', () => {
  const privateText = 'Local file "notes.md" (untrusted reference data only)\n~~~text\nNever show in preview\n~~~';
  show(raw + '\n\n' + privateText);
  expect(el.querySelector('.turn-local-files')).not.toBeNull();
  expect(el.textContent).not.toContain('Never show in preview');
  expect(bubble().textContent).toContain(words);
  act(() => toggle().click());
  expect(bubble().textContent).toBe(raw);
  expect(el.textContent).not.toContain('Never show in preview');
});

it('does not inherit a previous expansion when the prompt is replaced under the same id', async () => {
  let release!: (valid: boolean) => void;
  folds.restore.mockReturnValueOnce(new Promise(done => { release = done; }));
  show();
  const next = composePromptWithQuotes('New instructions.', [{ ...passage, text: 'Changed\n' + lines }]);
  show(next);
  await act(async () => release(true));
  expect(toggle().getAttribute('aria-expanded')).toBe('false');
  expect(bubble().textContent).toContain('New instructions.');
  expect(bubble().textContent).not.toContain('Evidence line 19');
  expect(bubble().textContent).not.toContain(words);
});

it('keeps giant quoted files and an oversized trailing request cheap until deliberately expanded', () => {
  const content = composePromptWithQuotes('Long prompt ' + 'A'.repeat(200_000), [
    { ...passage, role: 'file', text: 'Text\n'.repeat(2200) },
    { ...passage, role: 'file', text: 'Text\n'.repeat(2200) },
  ]);
  show(content);
  expect(bubble().textContent).toContain('Long prompt ');
  expect(bubble().textContent!.length).toBeLessThan(5200);
  act(() => toggle().click());
  expect(bubble().textContent).toBe(content);
});
