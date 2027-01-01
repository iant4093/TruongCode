// Pure helpers behind T27 right-click context menus: pointer placement with
// viewport clamp/flip, edit shortcut labels, text-range math for Cut/Paste,
// and the item models / enablement of every menu surface.
import { describe, expect, it } from 'vitest';
import {
  canOpenLink,
  clampTextRange,
  deleteTextRange,
  editMenuSections,
  editShortcuts,
  estimateContextMenuHeight,
  genericMenuSections,
  isMacPlatform,
  linkMenuSections,
  messageMenuSections,
  patchMenuSections,
  placeContextMenu,
  projectMenuSections,
  projectSwitcherMenuSections,
  replaceTextRange,
  tabMenuSections,
  type MenuSectionSpec,
} from '../lib/contextMenu';

const flat = (sections: readonly MenuSectionSpec[]) => sections.flatMap((section) => section.items);
const item = (sections: readonly MenuSectionSpec[], id: string) =>
  flat(sections).find((entry) => entry.id === id);
const ids = (sections: readonly MenuSectionSpec[]) => flat(sections).map((entry) => entry.id);

describe('placeContextMenu', () => {
  it('opens below/right of the pointer when there is room', () => {
    const placement = placeContextMenu(
      { x: 120, y: 100 },
      { width: 1440, height: 920 },
      { width: 236, estimatedHeight: 180 },
    );
    expect(placement.side).toBe('below');
    expect(placement.left).toBe(120);
    expect(placement.top).toBe(102);
    expect(placement.width).toBe(236);
    expect(placement.maxHeight).toBe(420);
  });

  it('flips above the pointer near the bottom edge at 1440×920', () => {
    const placement = placeContextMenu(
      { x: 700, y: 900 },
      { width: 1440, height: 920 },
      { width: 236, estimatedHeight: 180 },
    );
    expect(placement.side).toBe('above');
    expect(placement.left).toBe(700);
    expect(placement.top).toBe(900 - 2 - 180);
    expect(placement.top + 180).toBeLessThanOrEqual(920 - 8);
  });

  it('shifts left so the menu stays inside the right edge', () => {
    const placement = placeContextMenu(
      { x: 1436, y: 60 },
      { width: 1440, height: 920 },
      { width: 236, estimatedHeight: 180 },
    );
    expect(placement.left).toBe(1440 - 8 - 236);
    expect(placement.left + placement.width).toBe(1440 - 8);
    expect(placement.side).toBe('below');
  });

  it('flips above and shifts left at the bottom-right corner of 940×640', () => {
    const placement = placeContextMenu(
      { x: 938, y: 638 },
      { width: 940, height: 640 },
      { width: 280, minWidth: 258, maxHeight: 480, estimatedHeight: 390 },
    );
    expect(placement.side).toBe('above');
    expect(placement.left).toBe(940 - 8 - 280);
    // The pointer sits inside the 8px bottom inset, so the flipped menu is
    // clamped to end 8px above the viewport edge rather than at the pointer.
    expect(placement.top).toBe(640 - 8 - 390);
    expect(placement.top).toBeGreaterThanOrEqual(8);
    expect(placement.left + placement.width).toBeLessThanOrEqual(940 - 8);
    expect(placement.top + 390).toBeLessThanOrEqual(640 - 8);
  });

  it('clamps a bottom-left pointer inside both edges', () => {
    const placement = placeContextMenu(
      { x: 2, y: 639 },
      { width: 940, height: 640 },
      { width: 280, estimatedHeight: 390 },
    );
    expect(placement.left).toBe(8);
    expect(placement.side).toBe('above');
    expect(placement.top).toBe(640 - 8 - 390);
  });

  it('clamps the height to the chosen side so a tall menu scrolls instead of clipping', () => {
    const placement = placeContextMenu(
      { x: 500, y: 300 },
      { width: 940, height: 640 },
      { width: 280, maxHeight: 480, estimatedHeight: 600 },
    );
    // Space below is 640-8-300-2 = 330; above is 300-2-8 = 290 → stays below.
    expect(placement.side).toBe('below');
    expect(placement.maxHeight).toBe(330);
    expect(placement.top).toBe(302);
  });

  it('re-flips above once the measured height no longer fits below', () => {
    // A short estimate fits below (280px of room); the real 500px menu flips above.
    const placement = placeContextMenu(
      { x: 500, y: 350 },
      { width: 940, height: 640 },
      { width: 280, maxHeight: 480, estimatedHeight: 500 },
    );
    expect(placement.side).toBe('above');
    expect(placement.maxHeight).toBe(350 - 2 - 8);
    expect(placement.top).toBe(8);
    const shortEstimate = placeContextMenu(
      { x: 500, y: 350 },
      { width: 940, height: 640 },
      { width: 280, maxHeight: 480, estimatedHeight: 200 },
    );
    expect(shortEstimate.side).toBe('below');
    expect(shortEstimate.top).toBe(352);
  });

  it('caps maxHeight by the available above space when flipped', () => {
    const placement = placeContextMenu(
      { x: 500, y: 400 },
      { width: 940, height: 640 },
      { width: 280, maxHeight: 480, estimatedHeight: 500 },
    );
    // Below = 230, above = 390 → flips above and caps at 390.
    expect(placement.side).toBe('above');
    expect(placement.maxHeight).toBe(400 - 2 - 8);
    expect(placement.top).toBe(8);
  });

  it('never exceeds the viewport width for narrow windows or tiny maxWidth', () => {
    const narrow = placeContextMenu(
      { x: 20, y: 20 },
      { width: 180, height: 400 },
      { width: 280, minWidth: 258, estimatedHeight: 200 },
    );
    expect(narrow.width).toBe(180 - 16);
    expect(narrow.left).toBe(8);
    const capped = placeContextMenu(
      { x: 400, y: 40 },
      { width: 940, height: 640 },
      { width: 320, maxWidth: 240, estimatedHeight: 100 },
    );
    expect(capped.width).toBe(240);
  });

  it('clamps a pointer reported outside the viewport', () => {
    const placement = placeContextMenu(
      { x: -50, y: -20 },
      { width: 940, height: 640 },
      { width: 236, estimatedHeight: 120 },
    );
    expect(placement.left).toBe(8);
    expect(placement.top).toBe(8);
    expect(placement.side).toBe('below');
  });
});

describe('edit shortcut labels', () => {
  it('uses ⌘ hints on macOS and Ctrl elsewhere', () => {
    expect(editShortcuts(true)).toEqual({ cut: '⌘X', copy: '⌘C', paste: '⌘V', selectAll: '⌘A' });
    expect(editShortcuts(false)).toEqual({
      cut: 'Ctrl+X',
      copy: 'Ctrl+C',
      paste: 'Ctrl+V',
      selectAll: 'Ctrl+A',
    });
    expect(isMacPlatform('MacIntel')).toBe(true);
    expect(isMacPlatform('Win32')).toBe(false);
    expect(isMacPlatform('Linux x86_64')).toBe(false);
  });
});

describe('text range math (Cut / Copy / Paste insertion)', () => {
  it('clamps and orders selection ranges', () => {
    expect(clampTextRange('hello', -4, 99)).toEqual({ start: 0, end: 5 });
    expect(clampTextRange('hello', 4, 1)).toEqual({ start: 1, end: 4 });
    expect(clampTextRange('hello', Number.NaN, 2)).toEqual({ start: 0, end: 2 });
  });

  it('inserts pasted text at the caret and advances the caret', () => {
    const result = replaceTextRange('hello world', 5, 5, ', brave');
    expect(result.value).toBe('hello, brave world');
    expect(result.caret).toBe(12);
    expect(result.start).toBe(5);
    expect(result.end).toBe(12);
  });

  it('replaces the selected range instead of inserting beside it', () => {
    const result = replaceTextRange('hello world', 0, 5, 'bye');
    expect(result.value).toBe('bye world');
    expect(result.caret).toBe(3);
  });

  it('handles paste into an empty field and emoji (UTF-16 lengths)', () => {
    expect(replaceTextRange('', 0, 0, 'hi').value).toBe('hi');
    const emoji = replaceTextRange('ab', 1, 1, '😀');
    expect(emoji.value).toBe('a😀b');
    expect(emoji.caret).toBe(3);
  });

  it('deletes the selected range and returns the removed text for Cut', () => {
    const result = deleteTextRange('hello world', 0, 6);
    expect(result.value).toBe('world');
    expect(result.removed).toBe('hello ');
    expect(result.caret).toBe(0);
    expect(deleteTextRange('hello', 2, 4)).toEqual({ value: 'heo', caret: 2, removed: 'll' });
  });
});

describe('editMenuSections', () => {
  it('orders draft history before clipboard actions, with the available platform bindings', () => {
    const base = { canEdit: true, canPaste: true, hasSelection: false };
    for (const isMac of [true, false]) {
      const history = { undo: true, redo: false, undoShortcut: true, redoShortcut: true };
      const sections = editMenuSections({ ...base, isMac, history });
      expect(ids(sections)).toEqual(['undo', 'redo', 'cut', 'copy', 'paste', 'select-all']);
      expect(item(sections, 'undo')).toMatchObject({ enabled: true, shortcut: isMac ? '⌘Z' : 'Ctrl+Z' });
      expect(item(sections, 'redo')).toMatchObject({ enabled: false, shortcut: isMac ? '⇧⌘Z' : 'Ctrl+Y' });
      const custom = editMenuSections({ ...base, isMac, canEdit: false,
        history: { ...history, redo: true, undoShortcut: false, redoShortcut: false } });
      for (const id of ['undo', 'redo']) {
        expect(item(custom, id)?.shortcut).toBeUndefined();
        expect(item(custom, id)?.enabled).toBe(false);
      }
    }
  });

  it('offers a composer-only literal paste and leaves the shortcut off under a custom binding', () => {
    const options = { hasSelection: true, canEdit: true, canPaste: true };
    for (const isMac of [true, false]) {
      const plainPaste = { enabled: true, shortcut: true };
      const sections = editMenuSections({ ...options, isMac, plainPaste });
      expect(ids(sections)).toEqual(['cut', 'copy', 'paste', 'paste-plain', 'select-all']);
      expect(item(sections, 'paste-plain')).toMatchObject({
        label: 'Paste as plain text', enabled: true, shortcut: isMac ? '⇧⌘V' : 'Ctrl+Shift+V',
      });
      const conflict = editMenuSections({ ...options, isMac, plainPaste: { ...plainPaste, shortcut: false } });
      expect(item(conflict, 'paste-plain')?.shortcut).toBeUndefined();
      expect(item(conflict, 'paste-plain')?.enabled).toBe(true);
      expect(item(editMenuSections({ ...options, isMac, canEdit: false, plainPaste }), 'paste-plain')?.enabled).toBe(false);
      expect(item(editMenuSections({ ...options, isMac, plainPaste: { ...plainPaste, enabled: false } }), 'paste-plain')?.enabled).toBe(false);
    }
  });

  it('disables Cut/Copy without a selection and keeps Paste + Select all enabled', () => {
    const sections = editMenuSections({ hasSelection: false, canEdit: true, canPaste: true, isMac: true });
    expect(sections.map((section) => section.id)).toEqual(['clipboard', 'selection']);
    expect(ids(sections)).toEqual(['cut', 'copy', 'paste', 'select-all']);
    expect(item(sections, 'cut')?.enabled).toBe(false);
    expect(item(sections, 'copy')?.enabled).toBe(false);
    expect(item(sections, 'paste')?.enabled).toBe(true);
    expect(item(sections, 'select-all')?.enabled).toBe(true);
    expect(item(sections, 'cut')?.shortcut).toBe('⌘X');
    expect(item(sections, 'paste')?.shortcut).toBe('⌘V');
    expect(item(sections, 'select-all')?.shortcut).toBe('⌘A');
  });

  it('enables Cut/Copy when text is selected and swaps hints off macOS', () => {
    const sections = editMenuSections({ hasSelection: true, canEdit: true, canPaste: false, isMac: false });
    expect(item(sections, 'cut')?.enabled).toBe(true);
    expect(item(sections, 'copy')?.enabled).toBe(true);
    expect(item(sections, 'paste')?.enabled).toBe(false);
    expect(item(sections, 'copy')?.shortcut).toBe('Ctrl+C');
  });

  it('keeps Copy/Select all for read-only fields but disables Cut and Paste', () => {
    const sections = editMenuSections({ hasSelection: true, canEdit: false, canPaste: true, isMac: true });
    expect(item(sections, 'cut')?.enabled).toBe(false);
    expect(item(sections, 'copy')?.enabled).toBe(true);
    expect(item(sections, 'paste')?.enabled).toBe(false);
    expect(item(sections, 'select-all')?.enabled).toBe(true);
  });

  it('patchMenuSections updates only the matching item (async Paste state)', () => {
    const before = editMenuSections({ hasSelection: false, canEdit: true, canPaste: true, isMac: true });
    const after = patchMenuSections(before, 'paste', { enabled: false });
    expect(item(after, 'paste')?.enabled).toBe(false);
    expect(item(after, 'cut')?.enabled).toBe(false);
    expect(item(after, 'select-all')?.enabled).toBe(true);
    expect(item(after, 'paste')?.label).toBe('Paste');
  });
});

describe('tabMenuSections', () => {
  const base = { isActive: false, tabCount: 3, canReopen: true, canOpenSession: true };

  it('lists the OpenCode-like tab actions in grouped order', () => {
    const sections = tabMenuSections(base);
    expect(sections.map((section) => section.id)).toEqual(['tab', 'close', 'session']);
    expect(ids(sections)).toEqual([
      'tab-open',
      'tab-duplicate',
      'tab-close',
      'tab-close-others',
      'tab-close-all',
      'tab-reopen',
      'tab-closed-search',
      'tab-session-actions',
    ]);
    expect(flat(sections).every((entry) => entry.enabled)).toBe(true);
  });

  it('disables Open on the active tab and enablement follows tab/reopen/session state', () => {
    const active = tabMenuSections({ ...base, isActive: true, tabCount: 1, canReopen: false, canOpenSession: false });
    expect(item(active, 'tab-open')?.enabled).toBe(false);
    expect(item(active, 'tab-close-others')?.enabled).toBe(false);
    expect(item(active, 'tab-close-all')?.enabled).toBe(true);
    expect(item(active, 'tab-reopen')?.enabled).toBe(false);
    expect(item(active, 'tab-closed-search')?.enabled).toBe(true);
    expect(item(active, 'tab-session-actions')?.enabled).toBe(false);
    expect(item(active, 'tab-close')?.enabled).toBe(true);
    expect(item(active, 'tab-duplicate')?.enabled).toBe(true);
  });

  it('disables every tab action while a lock is active', () => {
    const locked = tabMenuSections({ ...base, canOpen: false });
    expect(item(locked, 'tab-open')?.enabled).toBe(false);
    expect(item(locked, 'tab-closed-search')?.enabled).toBe(false);
    expect(item(locked, 'tab-reopen')?.enabled).toBe(false);
    expect(item(locked, 'tab-duplicate')?.enabled).toBe(false);
    expect(item(locked, 'tab-close')?.enabled).toBe(false);
    expect(item(locked, 'tab-close-others')?.enabled).toBe(false);
    expect(item(locked, 'tab-close-all')?.enabled).toBe(false);
    expect(item(locked, 'tab-session-actions')?.enabled).toBe(false);
  });

  it('T78: adds Stop turn as the first section for a running tab and flips to Stopping…', () => {
    const running = tabMenuSections({ ...base, tabRunning: true });
    expect(running.map((section) => section.id)).toEqual(['stop', 'tab', 'close', 'session']);
    expect(ids(running)[0]).toBe('tab-stop');
    expect(item(running, 'tab-stop')?.label).toBe('Stop turn');
    expect(item(running, 'tab-stop')?.enabled).toBe(true);
    expect(item(running, 'tab-stop')?.description).toContain('Other sessions keep running');
    const stopping = tabMenuSections({ ...base, tabRunning: true, tabStopping: true });
    expect(item(stopping, 'tab-stop')?.label).toBe('Stopping…');
    expect(item(stopping, 'tab-stop')?.enabled).toBe(true);
    // Non-running tabs keep the old section shape/order exactly.
    expect(tabMenuSections(base).map((section) => section.id)).toEqual(['tab', 'close', 'session']);
  });
});

describe('messageMenuSections', () => {
  it('offers Copy message, Copy selection, Copy code and Select all when all apply', () => {
    const sections = messageMenuSections({
      messageText: 'Hello **world**',
      selectionText: 'world',
      codeText: 'const x = 1;',
      hasContent: true,
    });
    expect(ids(sections)).toEqual([
      'copy-message',
      'copy-selection',
      'copy-code',
      'select-all',
    ]);
    expect(flat(sections).every((entry) => entry.enabled)).toBe(true);
  });

  it('omits Copy selection / Copy code when there is no selection or code', () => {
    const sections = messageMenuSections({
      messageText: 'Plain answer',
      selectionText: '',
      codeText: '',
      hasContent: true,
    });
    expect(ids(sections)).toEqual(['copy-message', 'select-all']);
    expect(item(sections, 'copy-selection')).toBeUndefined();
    expect(item(sections, 'copy-code')).toBeUndefined();
  });

  it('offers only Copy selection when the message has no prose (tool-only output)', () => {
    const sections = messageMenuSections({
      messageText: '',
      selectionText: 'selected tool output',
      codeText: '',
      hasContent: false,
    });
    expect(ids(sections)).toEqual(['copy-selection']);
  });

  it('disables Copy message for a tool-only turn but keeps Select all when text exists', () => {
    const sections = messageMenuSections({
      messageText: '',
      selectionText: '',
      codeText: '',
      hasContent: true,
    });
    expect(item(sections, 'copy-message')?.enabled).toBe(false);
    expect(item(sections, 'select-all')?.enabled).toBe(true);
  });

  it('returns no menu when there is nothing real to copy or select', () => {
    expect(
      messageMenuSections({ messageText: '', selectionText: '', codeText: '', hasContent: false }),
    ).toEqual([]);
  });

  it('appends Fork from here and Rewind to here… for a persisted message', () => {
    const sections = messageMenuSections({
      messageText: 'Hello',
      selectionText: '',
      codeText: '',
      hasContent: true,
      history: { messageId: 'message-1' },
    });
    expect(ids(sections)).toEqual([
      'copy-message',
      'select-all',
      'fork-message',
      'rewind-message',
    ]);
    const fork = item(sections, 'fork-message');
    expect(fork?.label).toBe('Fork from here');
    expect(fork?.enabled).toBe(true);
    expect(fork?.danger).toBeUndefined();
    const rewind = item(sections, 'rewind-message');
    expect(rewind?.label).toBe('Rewind to here…');
    expect(rewind?.enabled).toBe(true);
    expect(rewind?.danger).toBe(true);
    // Copy actions are preserved alongside the history actions.
    expect(item(sections, 'copy-message')?.enabled).toBe(true);
    expect(item(sections, 'select-all')?.enabled).toBe(true);
    expect(sections.find((entry) => entry.id === 'history')?.items.map((entry) => entry.id)).toEqual(
      ['fork-message', 'rewind-message'],
    );
  });

  it('disables the history actions for an unsaved optimistic turn with an honest reason', () => {
    const sections = messageMenuSections({
      messageText: 'Streaming prompt',
      selectionText: '',
      codeText: '',
      hasContent: true,
      history: { messageId: null },
    });
    const fork = item(sections, 'fork-message');
    const rewind = item(sections, 'rewind-message');
    expect(fork?.enabled).toBe(false);
    expect(rewind?.enabled).toBe(false);
    expect(fork?.description).toBe('Available once this message is saved');
    expect(rewind?.description).toBe('Available once this message is saved');
    // Copy stays available while a turn streams.
    expect(item(sections, 'copy-message')?.enabled).toBe(true);
  });

  it('treats a blank history anchor as unavailable and keeps a history-only message actionable', () => {
    const blank = messageMenuSections({
      messageText: '',
      selectionText: '',
      codeText: '',
      hasContent: false,
      history: { messageId: '  ' },
    });
    expect(blank).toEqual([]);
    const historyOnly = messageMenuSections({
      messageText: '',
      selectionText: '',
      codeText: '',
      hasContent: false,
      history: { messageId: 'assistant-message' },
    });
    expect(ids(historyOnly)).toEqual(['fork-message', 'rewind-message']);
    expect(flat(historyOnly).every((entry) => entry.enabled)).toBe(true);
  });

  it('keeps the copy-only menu unchanged when no history options are passed', () => {
    const sections = messageMenuSections({
      messageText: 'Plain answer',
      selectionText: '',
      codeText: '',
      hasContent: true,
    });
    expect(item(sections, 'fork-message')).toBeUndefined();
    expect(item(sections, 'rewind-message')).toBeUndefined();
  });
});

describe('T46 message menu quote rows', () => {
  it('offers a separate question only alongside an eligible selection', () => {
    const options = { messageText: 'Answer', selectionText: 'word', codeText: '', hasContent: true };
    const quote = { messageText: 'Answer', selectionText: 'word', askOnSide: true };
    const selected = messageMenuSections({ ...options, quote });
    expect(ids(selected)).toEqual(['copy-message', 'copy-selection', 'quote-message', 'quote-selection',
      'ask-on-side', 'select-all']);
    expect(item(selected, 'ask-on-side')?.label).toBe('Ask on the side');
    for (const changed of [{ ...quote, askOnSide: false }, { ...quote, selectionText: '' }]) {
      expect(item(messageMenuSections({ ...options, quote: changed }), 'ask-on-side')).toBeUndefined();
    }
  });

  it('adds Quote message and Quote selection after the copy rows and before Select all', () => {
    const sections = messageMenuSections({
      messageText: 'Full assistant answer',
      selectionText: 'quick sentence',
      codeText: 'const x = 1;',
      hasContent: true,
      quote: { messageText: 'Full assistant answer', selectionText: 'quick sentence' },
    });
    expect(ids(sections)).toEqual([
      'copy-message',
      'copy-selection',
      'copy-code',
      'quote-message',
      'quote-selection',
      'select-all',
    ]);
    const messageQuote = item(sections, 'quote-message');
    expect(messageQuote?.label).toBe('Quote message');
    expect(messageQuote?.description).toBe('Quote this message into your next prompt');
    expect(messageQuote?.enabled).toBe(true);
    const selectionQuote = item(sections, 'quote-selection');
    expect(selectionQuote?.label).toBe('Quote selection');
    expect(selectionQuote?.description).toBe('Quote the selected text into your next prompt');
    expect(selectionQuote?.enabled).toBe(true);
    expect(sections.find((entry) => entry.id === 'quote')?.items.map((entry) => entry.id)).toEqual(
      ['quote-message', 'quote-selection'],
    );
    // Every existing copy row is preserved, enabled and in its original order.
    expect(sections.find((entry) => entry.id === 'copy')?.items.map((entry) => entry.id)).toEqual([
      'copy-message',
      'copy-selection',
      'copy-code',
    ]);
    expect(flat(sections).every((entry) => entry.enabled)).toBe(true);
  });

  it('offers Quote message only (no Quote selection) without a selection', () => {
    const sections = messageMenuSections({
      messageText: 'User request text',
      selectionText: '',
      codeText: '',
      hasContent: true,
      quote: { messageText: 'User request text', selectionText: '' },
    });
    expect(ids(sections)).toEqual(['copy-message', 'quote-message', 'select-all']);
    expect(item(sections, 'quote-selection')).toBeUndefined();
  });

  it('offers Quote selection on a tool-only message and no Quote message', () => {
    const sections = messageMenuSections({
      messageText: '',
      selectionText: 'selected tool output',
      codeText: '',
      hasContent: false,
      quote: { messageText: '', selectionText: 'selected tool output' },
    });
    expect(ids(sections)).toEqual(['copy-selection', 'quote-selection']);
    expect(item(sections, 'quote-message')).toBeUndefined();
    expect(item(sections, 'quote-selection')?.enabled).toBe(true);
  });

  it('keeps quote rows out when the T46 quote option is empty or omitted', () => {
    const empty = messageMenuSections({
      messageText: '',
      selectionText: 'selected tool output',
      codeText: '',
      hasContent: false,
      quote: { messageText: '   ', selectionText: '   ' },
    });
    expect(ids(empty)).toEqual(['copy-selection']);
    expect(item(empty, 'quote-message')).toBeUndefined();
    expect(item(empty, 'quote-selection')).toBeUndefined();

    // No quote option: the exact pre-T46 menu/shape is untouched.
    const legacy = messageMenuSections({
      messageText: 'Plain answer',
      selectionText: '',
      codeText: '',
      hasContent: true,
    });
    expect(ids(legacy)).toEqual(['copy-message', 'select-all']);
  });

  it('keeps history actions last after the quote rows', () => {
    const sections = messageMenuSections({
      messageText: 'Hello',
      selectionText: '',
      codeText: '',
      hasContent: true,
      quote: { messageText: 'Hello', selectionText: '' },
      history: { messageId: 'message-1' },
    });
    expect(ids(sections)).toEqual([
      'copy-message',
      'quote-message',
      'select-all',
      'fork-message',
      'rewind-message',
    ]);
    expect(sections[sections.length - 1]?.id).toBe('history');
  });

  it('yields a quote-only menu when the only real action is quoting a selection', () => {
    const sections = messageMenuSections({
      messageText: '',
      selectionText: '',
      codeText: '',
      hasContent: false,
      quote: { messageText: '', selectionText: 'only selected passage' },
    });
    expect(ids(sections)).toEqual(['quote-selection']);
    expect(item(sections, 'quote-selection')?.enabled).toBe(true);
  });

  it('returns [] when a blank quote option is the only input', () => {
    expect(
      messageMenuSections({
        messageText: '',
        selectionText: '',
        codeText: '',
        hasContent: false,
        quote: { messageText: ' ', selectionText: '' },
      }),
    ).toEqual([]);
  });
});

describe('link menu + open allowlist', () => {
  it('only offers Open link for URLs the existing helper can open', () => {
    const external = linkMenuSections({ url: 'https://example.com/docs', tauri: true });
    expect(ids(external)).toEqual(['copy-link']);
    expect(item(external, 'copy-link')?.enabled).toBe(true);

    const allowed = linkMenuSections({ url: 'https://github.com/iant4093/TruongCode/blob/main/README.md', tauri: true });
    expect(ids(allowed)).toEqual(['copy-link', 'open-link']);

    const browserPreview = linkMenuSections({ url: 'https://example.com/docs', tauri: false });
    expect(ids(browserPreview)).toEqual(['copy-link', 'open-link']);
  });

  it('matches the Tauri shell:allow-open scope (provider consoles + TruongCode GitHub)', () => {
    expect(canOpenLink('https://console.anthropic.com/settings/keys', true)).toBe(true);
    expect(canOpenLink('https://openrouter.ai/keys', true)).toBe(true);
    expect(canOpenLink('https://platform.openai.com/api-keys', true)).toBe(true);
    expect(canOpenLink('https://github.com/iant4093/TruongCode/releases/latest', true)).toBe(true);
    expect(canOpenLink('https://github.com/iant4093/TruongCode/blob/main/README.md?plain=1', true)).toBe(true);
    expect(canOpenLink('https://github.com/iant4093/TruongCode?tab=readme', true)).toBe(false);
    expect(canOpenLink('https://github.com/evil/repo', true)).toBe(false);
    expect(canOpenLink('https://console.anthropic.com/settings/keys?x=1', true)).toBe(false);
    expect(canOpenLink('https://console.anthropic.com/other', true)).toBe(false);
    expect(canOpenLink('javascript:alert(1)', true)).toBe(false);
    expect(canOpenLink('mailto:hi@example.com', true)).toBe(false);
    expect(canOpenLink('mailto:hi@example.com', false)).toBe(false);
    expect(canOpenLink('http://example.com', false)).toBe(true);
    expect(canOpenLink('not a url', false)).toBe(false);
  });

  it('never offers Open link for mailto (Copy link only) and returns [] for empty URLs', () => {
    expect(ids(linkMenuSections({ url: 'mailto:hi@example.com', tauri: false }))).toEqual(['copy-link']);
    expect(linkMenuSections({ url: '   ', tauri: false })).toEqual([]);
  });
});

describe('project + generic menus', () => {
  it('adds an optional Home search while preserving project actions and opening restrictions', () => {
    const options = { path: 'D:/Other/App', isCurrent: false, canOpen: true, offerSearch: true };
    const sections = projectMenuSections(options);
    expect(ids(sections)).toEqual(['project-open', 'project-search', 'project-copy-path', 'project-reveal']);
    expect(item(sections, 'project-search')?.enabled).toBe(true);
    expect(item(sections, 'project-reveal')?.enabled).toBe(false);
    expect(item(sections, 'project-copy-path')?.enabled).toBe(true);
    for (const change of [{ canOpen: false }, { path: '' }]) {
      expect(item(projectMenuSections({ ...options, ...change }), 'project-search')?.enabled).toBe(false);
    }
  });

  it('offers icon changes only alongside editable project names and keeps the same guards', () => {
    for (const canEditName of [undefined, false, true]) {
      for (const canOpen of [false, true]) {
        for (const path of ['/work/app', '']) {
          const menu = projectMenuSections({ path, isCurrent: false, canOpen, canEditName });
          const option = item(menu, 'project-icon');
          expect(!!option).toBe(canEditName !== undefined);
          expect(option?.enabled).toBe(item(menu, 'project-name')?.enabled);
          if (option) expect(option.enabled).toBe(!!canEditName && canOpen && !!path);
        }
      }
    }
  });

  it('offers Open project, Copy path and T32 Reveal for project rows', () => {
    const sections = projectMenuSections({ path: '/work/app', isCurrent: false, canOpen: true });
    expect(ids(sections)).toEqual(['project-open', 'project-copy-path', 'project-reveal']);
    expect(item(sections, 'project-open')?.label).toBe('Open project');
    expect(item(sections, 'project-copy-path')?.enabled).toBe(true);
    // Non-current projects are outside the active workspace: reveal disabled.
    expect(item(sections, 'project-reveal')?.enabled).toBe(false);
    expect(item(sections, 'project-open')?.enabled).toBe(true);
    expect(item(sections, 'project-copy-path')?.enabled).toBe(true);

    const current = projectMenuSections({ path: '/work/app', isCurrent: true, canOpen: false });
    expect(item(current, 'project-open')?.enabled).toBe(false);
    expect(item(current, 'project-copy-path')?.enabled).toBe(true);
    expect(item(current, 'project-reveal')?.enabled).toBe(true);
    expect(item(current, 'project-reveal')?.label).toBe('Reveal in Finder');

    const windows = projectMenuSections({
      path: '/work/app',
      isCurrent: true,
      canOpen: true,
      revealLabel: 'Show in File Explorer',
    });
    expect(item(windows, 'project-reveal')?.label).toBe('Show in File Explorer');

    const empty = projectMenuSections({ path: '  ', isCurrent: true, canOpen: true });
    expect(item(empty, 'project-open')?.enabled).toBe(false);
    expect(item(empty, 'project-copy-path')?.enabled).toBe(false);
    expect(item(empty, 'project-reveal')?.enabled).toBe(false);
  });

  it('offers Switch project…, Copy path and T32 Reveal for the sidebar switcher', () => {
    const sections = projectSwitcherMenuSections({ path: '/work/app', canOpen: true });
    expect(ids(sections)).toEqual(['project-switch', 'project-copy-path', 'project-reveal']);
    expect(item(sections, 'project-switch')?.label).toBe('Switch project…');
    expect(item(sections, 'project-reveal')?.enabled).toBe(true);
    expect(item(sections, 'project-reveal')?.label).toBe('Reveal in Finder');

    const locked = projectSwitcherMenuSections({ path: '/work/app', canOpen: false });
    expect(item(locked, 'project-switch')?.enabled).toBe(false);
    expect(item(locked, 'project-copy-path')?.enabled).toBe(true);
    // Reveal is independent of the runtime lock: it only needs a workspace path.
    expect(item(locked, 'project-reveal')?.enabled).toBe(true);

    const linux = projectSwitcherMenuSections({
      path: '/work/app',
      canOpen: true,
      revealLabel: 'Reveal in file manager',
    });
    expect(item(linux, 'project-reveal')?.label).toBe('Reveal in file manager');

    const empty = projectSwitcherMenuSections({ path: '', canOpen: false });
    expect(item(empty, 'project-reveal')?.enabled).toBe(false);
  });

  it('keeps the generic fallback non-empty with Copy enabled only when text is selected', () => {
    const none = genericMenuSections({ selectionText: '' });
    expect(ids(none)).toEqual(['generic-copy', 'generic-select-all']);
    expect(item(none, 'generic-copy')?.enabled).toBe(false);
    expect(item(none, 'generic-select-all')?.enabled).toBe(true);
    const selected = genericMenuSections({ selectionText: 'hello' });
    expect(item(selected, 'generic-copy')?.enabled).toBe(true);
  });
});

describe('estimateContextMenuHeight', () => {
  it('scales with items, separators, labels and an optional header', () => {
    const plain = editMenuSections({ hasSelection: true, canEdit: true, canPaste: true });
    const base = estimateContextMenuHeight(plain);
    expect(base).toBe(12 + 9 + 4 * 30);
    expect(estimateContextMenuHeight(plain, { header: true })).toBe(base + 44);
    const labeled = [{ id: 'x', label: 'Group', items: plain[0]!.items }];
    expect(estimateContextMenuHeight(labeled)).toBe(12 + 3 * 30 + 22);
  });
});
