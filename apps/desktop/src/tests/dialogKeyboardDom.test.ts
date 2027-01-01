// @vitest-environment jsdom
import { act, createElement, useRef } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { ContextMenuHost, getContextMenuRequest, hideContextMenu, openEditContextMenu, showContextMenu } from '../components/ContextMenu';
import { useDialogKeyboard, useEditorSaveKeys } from '../lib/dialogKeyboard';

const close = vi.fn();
const draft = 'Unsent draft\nwith a second line';
let node: HTMLDivElement;
let root: Root;
let field: HTMLTextAreaElement;

function Dialog({ busy = false, cycleTab = false }: { busy?: boolean; cycleTab?: boolean }) {
  const panel = useRef<HTMLDivElement>(null);
  useDialogKeyboard(panel, { cycleTab, blocked: () => busy, onCancel: close });
  return createElement('div', { ref: panel, role: 'dialog', 'aria-modal': true },
    createElement('button', null, 'First'),
    createElement('textarea', { defaultValue: draft }),
    createElement('button', null, 'Last'),
  );
}

function key(key: string, init: KeyboardEventInit = {}, consumed = false) {
  const event = new KeyboardEvent('keydown', { key, cancelable: true, bubbles: true, ...init });
  if (consumed) event.preventDefault();
  act(() => { document.activeElement!.dispatchEvent(event); });
  return event.defaultPrevented;
}

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  close.mockReset();
  node = document.createElement('div');
  document.body.append(node);
  root = createRoot(node);
  act(() => root.render(createElement(Dialog)));
  field = node.querySelector('textarea')!;
  field.focus();
  field.setSelectionRange(2, 10, 'backward');
});

afterEach(() => {
  window.dispatchEvent(new KeyboardEvent('keyup', { key: 'Escape' }));
  act(() => { hideContextMenu(); root.unmount(); });
  node.remove();
  vi.unstubAllGlobals();
});

it.each([['Escape', false], ['Tab', false], ['Tab', true]] as const)(
  'lets the field menu return the exact selection on %s (shift: %s)',
  async (action, shiftKey) => {
    const host = document.createElement('div');
    document.body.append(host);
    const menu = createRoot(host);
    try {
      await act(async () => menu.render(createElement(ContextMenuHost)));
      key('F10', { shiftKey: true });
      expect(getContextMenuRequest()?.anchor).toBe(field);
      expect(document.activeElement?.closest('#edit-context-menu')).toBeTruthy();
      expect(key(action, { shiftKey })).toBe(true);
      await act(async () => { await new Promise(resolve => setTimeout(resolve, 0)); });
      expect(getContextMenuRequest()).toBeNull();
      expect(document.activeElement).toBe(field);
      expect([field.value, field.selectionStart, field.selectionEnd, field.selectionDirection])
        .toEqual([draft, 2, 10, 'backward']);
      if (action === 'Escape') {
        expect(key('Escape', { repeat: true })).toBe(true);
        expect(key('Enter')).toBe(true);
        window.dispatchEvent(new KeyboardEvent('keyup', { key: 'Escape' }));
        expect(key('Enter')).toBe(false);
      }
      expect(close).not.toHaveBeenCalled();
      expect(key('Escape')).toBe(true);
      expect(close).toHaveBeenCalledTimes(1);
    } finally {
      act(() => menu.unmount());
      host.remove();
    }
  },
);

it('only cycles opted-in fields, skipping unavailable controls and retaining scrollable regions', () => {
  const [first, last] = node.querySelectorAll('button');
  expect(key('Tab')).toBe(false);
  expect(document.activeElement).toBe(field);
  act(() => root.render(createElement(Dialog, { cycleTab: true })));
  field.readOnly = true;
  const region = document.createElement('div');
  region.setAttribute('role', 'region');
  region.tabIndex = 0;
  const hidden = document.createElement('button');
  hidden.hidden = true;
  const inert = document.createElement('button');
  inert.setAttribute('inert', '');
  field.after(hidden, inert, region);
  last.disabled = true;
  for (const init of [{ isComposing: true }, { keyCode: 229 }, { ctrlKey: true }, { altKey: true }, { metaKey: true }]) {
    expect(key('Tab', init)).toBe(false);
  }
  expect(key('ArrowRight')).toBe(false);
  expect(document.activeElement).toBe(field);
  expect(key('Tab')).toBe(true);
  expect(document.activeElement).toBe(region);
  expect(key('Tab')).toBe(true);
  expect(document.activeElement).toBe(first);
  last.disabled = false;
  key('Tab', { shiftKey: true });
  expect(document.activeElement).toBe(last);
  region.tabIndex = -1;
  key('Tab', { shiftKey: true });
  expect(document.activeElement).toBe(field);
  expect(field.value).toBe(draft);
});

it('respects native editing, consumed events, disabled dismissal and ordinary boundary wrapping', () => {
  const [first, last] = node.querySelectorAll('button');
  first.focus();
  for (const init of [{ isComposing: true }, { keyCode: 229 }, { altKey: true }, { ctrlKey: true }, { metaKey: true }]) {
    expect(key('Tab', { ...init, shiftKey: true })).toBe(false);
    expect(key('Escape', init)).toBe(false);
  }
  key('Tab', { shiftKey: true }, true);
  key('Escape', {}, true);
  key('Escape', { shiftKey: true });
  key('Escape', { repeat: true });
  expect(document.activeElement).toBe(first);
  expect(close).not.toHaveBeenCalled();
  expect(key('Tab', { shiftKey: true })).toBe(true);
  expect(document.activeElement).toBe(last);
  expect(key('Tab')).toBe(true);
  expect(document.activeElement).toBe(first);
  act(() => root.render(createElement(Dialog, { busy: true })));
  key('Escape');
  expect(close).not.toHaveBeenCalled();
});

it.each(['own', 'different field', 'different menu'])('retires only the unmounted panel’s Edit menu (%s)', mode => {
  const other = document.createElement('textarea');
  document.body.append(other);
  try {
    act(() => openEditContextMenu(field, { x: 12, y: 12 }));
    if (mode === 'different field') act(() => openEditContextMenu(other, { x: 15, y: 15 }));
    if (mode === 'different menu') act(() => {
      showContextMenu({ menuId: 'other', label: 'Other', anchor: field, x: 12, y: 12, sections: [] });
    });
    const request = getContextMenuRequest();
    expect(request).not.toBeNull();
    act(() => root.render(null));
    expect(getContextMenuRequest()).toBe(mode === 'own' ? null : request);
  } finally {
    other.remove();
  }
});

it('leaves a newer visible modal in charge of its own keyboard events', () => {
  const other = document.createElement('div');
  other.setAttribute('aria-modal', 'true');
  other.tabIndex = -1;
  document.body.append(other);
  try {
    other.focus();
    expect(key('Tab')).toBe(false);
    expect(key('Escape')).toBe(false);
    expect(document.activeElement).toBe(other);
    expect(close).not.toHaveBeenCalled();
  } finally {
    other.remove();
  }
});

function DraftForm({ blocked }: { blocked: boolean }) {
  return createElement('form', useEditorSaveKeys(blocked), createElement('textarea', { defaultValue: draft }));
}

it('submits once per deliberate Ctrl or Command Enter and leaves composition and multiline keys native', () => {
  const render = (blocked: boolean) => act(() => root.render(createElement(DraftForm, { blocked })));
  render(false);
  const editor = node.querySelector('textarea')!;
  const submit = vi.spyOn(editor.form!, 'requestSubmit').mockImplementation(() => {});
  editor.focus();
  editor.setSelectionRange(2, 10, 'backward');
  const ctrl = { ctrlKey: true };
  expect(key('Enter')).toBe(false);
  expect(key('Enter', { shiftKey: true })).toBe(false);
  expect(key('Enter', { ...ctrl, isComposing: true })).toBe(false);
  expect(key('Enter', { ...ctrl, keyCode: 229 })).toBe(false);
  expect(key('Enter', ctrl, true)).toBe(true);
  for (const extra of [{ altKey: true }, { shiftKey: true }, { metaKey: true }, { repeat: true }]) {
    expect(key('Enter', { ...ctrl, ...extra })).toBe(true);
  }
  const graph = new KeyboardEvent('keydown', { ...ctrl, key: 'Enter', bubbles: true, cancelable: true });
  vi.spyOn(graph, 'getModifierState').mockImplementation(name => name === 'AltGraph');
  act(() => { editor.dispatchEvent(graph); });
  expect(graph.defaultPrevented).toBe(true);
  act(() => openEditContextMenu(editor, { x: 12, y: 12 }));
  expect(getContextMenuRequest()?.anchor).toBe(editor);
  key('Enter', ctrl);
  act(() => hideContextMenu());
  render(true);
  key('Enter', ctrl);
  render(false);
  expect(submit).not.toHaveBeenCalled();
  expect([editor.value, editor.selectionStart, editor.selectionEnd, editor.selectionDirection])
    .toEqual([draft, 2, 10, 'backward']);
  expect(key('Enter', ctrl)).toBe(true);
  expect(submit).toHaveBeenCalledTimes(1);
  expect(key('Enter', { metaKey: true })).toBe(true);
  expect(submit).toHaveBeenCalledTimes(2);
});
