// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { ContextMenuHost, getContextMenuRequest, hideContextMenu } from '../components/ContextMenu';
import { QuoteSelectionPopover } from '../components/QuoteSelectionPopover';
import { TurnCard } from '../components/TurnCard';
import * as clipboard from '../lib/clipboard';
import { buildTurnsFromMessages } from '../lib/ledger';
import { addMessageQuote, composePromptWithQuotes, type MessageQuote } from '../lib/messageQuotes';
import { captureTranscriptPaletteSelection } from '../lib/messageQuotesDom';
import { holdQuotes, rememberQuoteOrigin } from '../lib/parkedQuotes';
import { MESSAGE_ID, MESSAGE_ID_2, SESSION_ID_2, assistantMessage, session, textPart, userMessage } from './fixtures';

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
  renderTurn(turn, revealPrompts, foldUserMessages);
}
function renderTurn(turn: ReturnType<typeof buildTurnsFromMessages>[number], revealPrompts = false, foldUserMessages = true) {
  act(() => root.render(createElement(TurnCard, {
    turn, selectedCallId: null, onSelectTool: noop, onForkHere: noop, onRewindHere: noop, onQuote: quote,
    sessionLinks: new Map(), onOpenSessionLink: open, foldUserMessages, revealPrompts, promptFolds: folds,
  })));
}

function requestFor(target: Element) {
  act(() => { target.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true })); });
  const menu = getContextMenuRequest()!;
  expect(menu.textActions).toMatchObject({ selectAll: 'select-all', copy: 'copy-selection' });
  return menu;
}

it('keeps live quotes from identical replies distinct and retires a stale selection menu', async () => {
  const text = 'Repeated words';
  const turn = buildTurnsFromMessages([
    userMessage(MESSAGE_ID, words),
    assistantMessage(SESSION_ID_2, [textPart(text)]),
    assistantMessage(MESSAGE_ID_2, [textPart(text)]),
  ])[0]!;
  renderTurn(turn);
  const replies = el.querySelectorAll<HTMLElement>('.turn-feed > .md-body');
  expect(replies).toHaveLength(2);
  expect(replies[1].parentElement?.dataset.quoteMessageId).toBe(MESSAGE_ID_2);
  expect(Array.from(replies, item => item.dataset.findMessageId)).toEqual([SESSION_ID_2, MESSAGE_ID_2]);
  function command(index: number, id = 'quote-selection') {
    const target = replies[index].querySelector('p')!;
    document.getSelection()!.setBaseAndExtent(target.firstChild!, text.length, target.firstChild!, 0);
    const action = requestFor(target).sections.flatMap(section => section.items).find(item => item.id === id)!;
    hideContextMenu();
    return action;
  }
  await command(0).onSelect();
  await command(1).onSelect();
  const selected = { text, role: 'assistant', turnId: turn.id };
  expect(quote.mock.calls).toEqual([
    [{ ...selected, messageId: null }],
    [{ ...selected, messageId: MESSAGE_ID_2 }],
  ]);
  const board = { activeSession: session(), workspacePath: '/workspace', turns: [turn] };
  for (const [index, [draft]] of quote.mock.calls.entries()) {
    const card = addMessageQuote([], draft, { id: 'quote-1' }).quote!;
    rememberQuoteOrigin(card, board);
    expect(await holdQuotes([card], board)).toEqual(index === 0 ? undefined : [card]);
  }
  const stale = command(1);
  delete replies[1].dataset.findMessageId;
  await stale.onSelect();
  expect(quote).toHaveBeenCalledTimes(2);
  replies[1].dataset.findMessageId = MESSAGE_ID_2;
  await command(0, 'quote-message').onSelect();
  expect(quote).toHaveBeenLastCalledWith({ ...selected, text: text + '\n\n' + text, messageId: MESSAGE_ID_2 });
});

it('captures the same literal reply code from the floating Quote and the selection menu', async () => {
  const text = '\t  emit("two  words")';
  const turn = buildTurnsFromMessages([
    userMessage(MESSAGE_ID, words), assistantMessage(SESSION_ID_2, [textPart('~~~\n' + text + '\n~~~')]),
  ])[0]!;
  renderTurn(turn);
  const code = el.querySelector<HTMLElement>('.turn-feed .md-body pre code')!;
  const pop = createRoot(el.appendChild(document.createElement('div')));
  const selection = document.getSelection()!;
  const select = () => {
    const range = document.createRange();
    range.selectNodeContents(code);
    range.getBoundingClientRect = () => new DOMRect(20, 50, 100, 12);
    selection.removeAllRanges();
    selection.addRange(range);
    act(() => { document.dispatchEvent(new Event('selectionchange')); });
  };
  try {
    act(() => pop.render(createElement(QuoteSelectionPopover, { onQuote: quote })));
    select();
    expect(selection.toString()).toBe(text);
    act(() => document.querySelector<HTMLButtonElement>('.quote-selection-button')!.click());
    select();
    const command = requestFor(code).sections.flatMap(section => section.items).find(item => item.id === 'quote-selection')!;
    act(() => hideContextMenu());
    await command.onSelect();
    const expected = { text, layout: 'code', role: 'assistant', turnId: turn.id, messageId: SESSION_ID_2 };
    expect(quote.mock.calls).toEqual([[expected], [expected]]);
  } finally {
    act(() => pop.unmount());
  }
});

it('keeps a reversed selection inside one message and never substitutes a matching occurrence', async () => {
  show('same same', false, false);
  const copy = vi.spyOn(clipboard, 'copyToClipboard').mockResolvedValue(true);
  const node = document.createTreeWalker(bubble(), NodeFilter.SHOW_TEXT).nextNode()!;
  const selection = document.getSelection()!;
  selection.setBaseAndExtent(node, 4, node, 0);
  const first = requestFor(bubble());
  hideContextMenu();
  expect(first.textActions!.nativeCopy()).toBe('same');
  const stale = requestFor(bubble());
  const original = stale.sections.flatMap(section => section.items).find(item => item.id === 'copy-selection')!;
  selection.setBaseAndExtent(node, 9, node, 5);
  hideContextMenu();
  expect(stale.textActions!.nativeCopy()).toBeUndefined();
  await original.onSelect();
  expect(copy).not.toHaveBeenCalled();
  const outside = document.createElement('p');
  outside.textContent = 'same';
  el.appendChild(outside);
  selection.selectAllChildren(outside);
  const foreign = requestFor(bubble());
  expect(foreign.sections.flatMap(section => section.items.map(item => item.id))).not.toContain('copy-selection');
  expect(foreign.textActions!.nativeCopy()).toBeUndefined();
  expect(copy).not.toHaveBeenCalled();
});

it.each(['cleared', 'moved', 'reversed', 'reloaded', 'hidden', 'editor'])(
  'checks a quote selection again after it is %s without disturbing another edit', async change => {
    show('same same', false, false);
    const previous = bubble();
    const node = document.createTreeWalker(previous, NodeFilter.SHOW_TEXT).nextNode()!;
    const editor = el.appendChild(document.createElement('textarea'));
    editor.value = 'Unrelated draft';
    const selection = document.getSelection()!;
    selection.setBaseAndExtent(node, 4, node, 0);
    const commands = requestFor(previous).sections.flatMap(section => section.items);
    const stale = commands.find(item => item.id === 'quote-selection')!;
    if (change === 'cleared') selection.removeAllRanges();
    if (change === 'moved') selection.setBaseAndExtent(node, 9, node, 5);
    if (change === 'reversed') selection.setBaseAndExtent(node, 0, node, 4);
    if (change === 'reloaded') {
      show('same same', false, false);
      expect(bubble()).toBe(previous);
    }
    if (change === 'hidden') previous.hidden = true;
    if (change === 'editor') {
      editor.focus();
      editor.setSelectionRange(3, 5);
    }
    hideContextMenu();
    await stale.onSelect();
    expect(quote).not.toHaveBeenCalled();
    expect(editor.value).toBe('Unrelated draft');
    if (change === 'editor') {
      expect(document.activeElement).toBe(editor);
      expect(editor.selectionStart).toBe(3);
      expect(editor.selectionEnd).toBe(5);
    }
    previous.hidden = false;
    editor.blur();
    selection.setBaseAndExtent(node, 9, node, 5);
    const fresh = requestFor(previous).sections.flatMap(section => section.items);
    hideContextMenu();
    await fresh.find(item => item.id === 'quote-selection')!.onSelect();
    expect(quote).toHaveBeenCalledExactlyOnceWith({
      text: 'same', role: 'user', turnId: 'turn-' + MESSAGE_ID, messageId: MESSAGE_ID,
    });
  });

it.each(['cleared', 'moved', 'reloaded', 'during press'])(
  'checks the live floating quote before a delayed selectionchange after %s', change => {
    show('same same', false, false);
    const previous = bubble();
    const node = document.createTreeWalker(previous, NodeFilter.SHOW_TEXT).nextNode()!;
    const pop = createRoot(el.appendChild(document.createElement('div')));
    const button = () => document.querySelector<HTMLButtonElement>('.quote-selection-button')!;
    const refresh = () => act(() => { document.dispatchEvent(new Event('selectionchange')); });
    const selection = document.getSelection()!;
    const set = (offset: number) => {
      const range = document.createRange();
      range.setStart(node, offset);
      range.setEnd(node, offset + 4);
      range.getBoundingClientRect = () => new DOMRect(20, 50, 100, 12);
      selection.removeAllRanges();
      selection.addRange(range);
    };
    try {
      act(() => pop.render(createElement(QuoteSelectionPopover, { onQuote: quote })));
      set(0);
      refresh();
      const old = button();
      expect(old).toBeTruthy();
      if (change === 'during press') {
        old.dispatchEvent(new MouseEvent('mousedown', { detail: 1, bubbles: true, cancelable: true }));
      }
      if (change === 'reloaded') {
        show('same same', false, false);
        expect(bubble()).toBe(previous);
      } else if (change === 'cleared') selection.removeAllRanges();
      else set(5);
      if (change === 'during press') refresh();
      act(() => {
        old.dispatchEvent(new MouseEvent('click', { detail: 1, bubbles: true, cancelable: true }));
      });
      expect(quote).not.toHaveBeenCalled();
      set(5);
      refresh();
      act(() => button().click());
      expect(quote).toHaveBeenCalledExactlyOnceWith({
        text: 'same', role: 'user', turnId: 'turn-' + MESSAGE_ID, messageId: MESSAGE_ID,
      });
    } finally {
      act(() => pop.unmount());
    }
  });

it.each(['owner', 'different turn', 'message', 'body', 'node', 'source', 'hidden', 'folded', 'detached'])(
  'never applies the previous palette range after a change to the %s', change => {
    const draw = () => renderTurn(buildTurnsFromMessages([
      userMessage(MESSAGE_ID, 'same same'), assistantMessage(SESSION_ID_2, [textPart('same same')]),
    ])[0]!);
    draw();
    el.tabIndex = 0;
    el.focus();
    const target = change === 'folded' ? bubble() : el.querySelector<HTMLElement>('.turn-feed .md-body')!;
    const node = document.createTreeWalker(target, NodeFilter.SHOW_TEXT).nextNode()! as Text;
    const selection = document.getSelection()!;
    selection.setBaseAndExtent(node, 9, node, 5);
    const resume = captureTranscriptPaletteSelection(el);
    expect(resume).toBeDefined();
    selection.removeAllRanges();
    if (change === 'owner') {
      draw();
      expect(target.contains(node)).toBe(true);
    }
    if (change === 'different turn') target.closest<HTMLElement>('.turn')!.dataset.turnId = 'other';
    if (change === 'message') target.closest<HTMLElement>('.turn-feed')!.dataset.quoteMessageId = MESSAGE_ID_2;
    if (change === 'body') target.dataset.findMessageId = MESSAGE_ID_2;
    if (change === 'node') node.replaceWith(node.cloneNode(true));
    if (change === 'source') node.replaceData(5, 4, 'else');
    if (change === 'hidden') target.hidden = true;
    if (change === 'folded') target.classList.add('is-folded');
    if (change === 'detached') target.remove();
    resume!();
    expect(selection.isCollapsed).toBe(true);
    expect(quote).not.toHaveBeenCalled();
  });

it('retains only the unchanged prompt during reply updates and restores it once', () => {
  const build = (reply: string) => buildTurnsFromMessages([
    userMessage(MESSAGE_ID, 'same same'), assistantMessage(SESSION_ID_2, [textPart(reply)]),
  ])[0]!;
  const before = build('First');
  renderTurn(before);
  el.tabIndex = 0;
  el.focus();
  const node = document.createTreeWalker(bubble(), NodeFilter.SHOW_TEXT).nextNode()!;
  const selection = document.getSelection()!;
  selection.setBaseAndExtent(node, 9, node, 5);
  const resume = captureTranscriptPaletteSelection(el);
  expect(resume).toBeDefined();
  selection.removeAllRanges();
  renderTurn({ ...build('Next'), request: before.request });
  resume!();
  expect([selection.anchorNode, selection.anchorOffset, selection.focusNode, selection.focusOffset])
    .toEqual([node, 9, node, 5]);
  selection.removeAllRanges();
  resume!();
  expect(selection.isCollapsed).toBe(true);
});

function selectedMenu(reply: boolean) {
  const turn = buildTurnsFromMessages([
    userMessage(MESSAGE_ID, 'same same'), assistantMessage(SESSION_ID_2, [textPart('same same')]),
  ])[0]!;
  renderTurn(turn);
  el.className = 'workbench-scroll';
  el.tabIndex = 0;
  const editor = el.appendChild(document.createElement('textarea'));
  editor.className = 'composer-input';
  editor.value = 'A separate draft';
  editor.setSelectionRange(2, 6, 'backward');
  const host = createRoot(el.appendChild(document.createElement('div')));
  act(() => host.render(createElement(ContextMenuHost)));
  const body = reply ? el.querySelector<HTMLElement>('.turn-feed .md-body p')! : bubble();
  const node = document.createTreeWalker(body, NodeFilter.SHOW_TEXT).nextNode()!;
  const selection = document.getSelection()!;
  el.focus();
  selection.setBaseAndExtent(node, 4, node, 0);
  const request = requestFor(body);
  const item = document.activeElement!;
  expect(item.closest('#message-context-menu')).not.toBeNull();
  const close = (key = 'Escape') => act(() => {
    item.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true }));
  });
  return { body, node, selection, editor, request, close, cleanup: () => act(() => host.unmount()) };
}

it.each([[true, 'Escape'], [false, 'Escape'], [true, 'ArrowLeft'], [false, 'Tab']] as const)(
  'returns the selected transcript on menu dismissal (reply %s, %s) without selecting an unrelated draft',
  (reply, key) => {
    const { node, selection, editor, close, cleanup } = selectedMenu(reply);
    try {
      close(key);
      expect(getContextMenuRequest()).toBeNull();
      expect(document.activeElement).toBe(el);
      expect([selection.anchorNode, selection.anchorOffset, selection.focusNode, selection.focusOffset])
        .toEqual([node, 4, node, 0]);
      expect([editor.value, editor.selectionStart, editor.selectionEnd, editor.selectionDirection])
        .toEqual(['A separate draft', 2, 6, 'backward']);
      expect(quote).not.toHaveBeenCalled();
    } finally { cleanup(); }
  });

it.each(['moved', 'hidden', 'replaced', 'focus', 'dismissed'])(
  'does not refocus or revive a %s transcript selection from an old menu', change => {
    const { body, node, selection, editor, request, close, cleanup } = selectedMenu(false);
    try {
      if (change === 'moved') selection.setBaseAndExtent(node, 9, node, 5);
      if (change === 'hidden') body.hidden = true;
      if (change === 'replaced') {
        show('same same');
        expect(bubble()).toBe(body);
      }
      if (change === 'focus') act(() => editor.focus());
      if (change === 'dismissed') act(() => hideContextMenu());
      if (getContextMenuRequest()) close();
      const previous = document.activeElement;
      expect(previous).not.toBe(el);
      if (change === 'focus') expect(previous).toBe(editor);
      else expect(previous).not.toBe(editor);
      request.restoreFocus?.();
      expect(document.activeElement).toBe(previous);
      if (change === 'moved') expect([selection.anchorOffset, selection.focusOffset]).toEqual([9, 5]);
      expect(quote).not.toHaveBeenCalled();
    } finally { cleanup(); }
  });

it('keeps the composer fallback for a deliberate quote action and an unselected message', async () => {
  const { body, selection, editor, cleanup } = selectedMenu(false);
  try {
    await act(async () => document.querySelector<HTMLButtonElement>('[data-menu-item="quote-selection"]')!.click());
    expect(quote).toHaveBeenCalledOnce();
    expect(document.activeElement).toBe(editor);
    el.focus();
    selection.removeAllRanges();
    requestFor(body);
    act(() => {
      document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
    });
    expect(document.activeElement).toBe(editor);
  } finally { cleanup(); }
});

it('retires a menu on identical history replacement or focus loss, even with the same DOM node', async () => {
  show(words);
  const host = createRoot(el.appendChild(document.createElement('div')));
  const copy = vi.spyOn(clipboard, 'copyToClipboard').mockResolvedValue(true);
  try {
    act(() => host.render(createElement(ContextMenuHost)));
    for (const replace of [true, false]) {
      const body = bubble();
      const captured = requestFor(body);
      expect(document.activeElement?.closest('#message-context-menu')).not.toBeNull();
      const commands = captured.sections.flatMap(section => section.items);
      if (replace) show(words);
      else act(() => hideContextMenu());
      expect(bubble()).toBe(body);
      expect(getContextMenuRequest()).toBeNull();
      await commands.find(item => item.id === 'select-all')!.onSelect();
      await commands.find(item => item.id === 'copy-message')!.onSelect();
      expect(document.getSelection()?.isCollapsed).toBe(true);
      expect(copy).not.toHaveBeenCalled();
    }
  } finally {
    act(() => host.unmount());
  }
});

it('keeps the unchanged prompt available while the reply advances and retires the previous reply', async () => {
  const turn = (text: string) => buildTurnsFromMessages([
    userMessage(MESSAGE_ID, words), assistantMessage(SESSION_ID_2, [textPart(text)]),
  ])[0]!;
  const before = turn('Old answer');
  const next = { ...turn('New answer'), request: before.request };
  renderTurn(before);
  const prompt = requestFor(bubble());
  renderTurn(next);
  expect(getContextMenuRequest()).toBe(prompt);
  hideContextMenu();
  await prompt.sections.flatMap(s => s.items).find(item => item.id === 'select-all')!.onSelect();
  expect(document.getSelection()?.toString()).toBe(words);
  const answer = requestFor(el.querySelector('.turn-feed')!);
  expect(answer.sections.flatMap(s => s.items.map(item => item.id))).not.toContain('copy-selection');
  renderTurn(before);
  expect(getContextMenuRequest()).toBeNull();
  await answer.sections.flatMap(s => s.items).find(item => item.id === 'select-all')!.onSelect();
  expect(document.getSelection()?.toString()).toBe(words);
});

async function menu(id: string) {
  await act(async () => {
    bubble().dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true }));
    const action = getContextMenuRequest()?.sections.flatMap(section => section.items).find(item => item.id === id);
    expect(action).toBeDefined();
    hideContextMenu();
    await action!.onSelect();
  });
}

it('retires a pending fallback when an editor takes focus even if it returns to the page', async () => {
  show(words);
  const editor = el.appendChild(document.createElement('input'));
  const copy = vi.spyOn(clipboard, 'copyToClipboard').mockImplementation(async (_text, valid) => {
    expect(valid?.()).toBe(true);
    editor.focus();
    editor.blur();
    expect(document.activeElement).toBe(document.body);
    expect(valid?.()).toBe(false);
    return false;
  });
  await menu('copy-message');
  expect(copy).toHaveBeenCalledExactlyOnceWith(words, expect.any(Function), el.querySelector('.turn'), { exact: true });
});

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
  expect(copy).toHaveBeenCalledExactlyOnceWith(raw, expect.any(Function), el.querySelector('.turn'), { exact: true });
  expect(copy.mock.calls[0][1]!()).toBe(false);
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
