// @vitest-environment jsdom
// T27 DOM-level tests: React-compatible Cut/Copy/Paste/Select all on
// controlled fields (fallback native setter + input event, and the native
// execCommand path), plus link/code/message text extraction helpers.
import { act, createElement, useState } from 'react';
import type { ChangeEvent } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
  ContextMenuHost, fileMenuPosition, getContextMenuRequest, hideContextMenu, openEditContextMenu, openGenericContextMenu,
} from '../components/ContextMenu';
import {
  bindFieldPaste,
  copyFieldSelection,
  cutFieldSelection,
  deleteFieldRange,
  fieldLabel,
  findCodeBlockText,
  findExternalLink,
  insertFieldText,
  isTextField,
  pasteIntoField,
  pointFromElement,
  readClipboardText,
  readFieldSelection,
  selectAllField,
  selectElementText,
  setFieldValue,
} from '../lib/fieldEdit';
import { bindFindSelection } from '../lib/findSelection';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

it.each(['scroll', 'horizontal', 'row', 'view', 'field', 'replaced', 'hidden', 'busy', 'disabled',
  'selection', 'owner', 'dialog', 'background'])('rejects a delayed file scroll exemption after %s', reason => {
  const panel = document.body.appendChild(document.createElement('div'));
  const field = panel.appendChild(document.createElement('input'));
  const view = panel.appendChild(document.createElement('div'));
  const row = view.appendChild(document.createElement('div'));
  view.id = 'choices';
  row.id = 'result';
  field.setAttribute('aria-controls', view.id);
  field.setAttribute('aria-activedescendant', row.id);
  row.setAttribute('aria-selected', 'true');
  field.getBoundingClientRect = () => new DOMRect(10, 10, 320, 30);
  view.getBoundingClientRect = () => new DOMRect(10, 50, 320, 240);
  row.getBoundingClientRect = () => new DOMRect(10, 220, 320, 30);
  view.scrollTop = 28.5;
  let current = true;
  expect(fileMenuPosition(row, field, () => current)).toBeUndefined();
  field.focus();
  const same = fileMenuPosition(row, field, () => current)!;
  expect(same(view, field)).toBe(true);
  expect(same(panel, field)).toBe(false);
  expect(same(view, row)).toBe(false);
  switch (reason) {
    case 'scroll': view.scrollTop += 0.5; break;
    case 'horizontal': view.scrollLeft++; break;
    case 'row': row.getBoundingClientRect = () => new DOMRect(10, 221, 320, 30); break;
    case 'view': view.getBoundingClientRect = () => new DOMRect(10, 50, 320, 239); break;
    case 'field': field.getBoundingClientRect = () => new DOMRect(10, 10, 310, 30); break;
    case 'replaced': row.replaceWith(row.cloneNode()); break;
    case 'hidden': view.hidden = true; break;
    case 'busy': view.setAttribute('aria-busy', 'true'); break;
    case 'disabled': field.disabled = true; break;
    case 'selection': field.setAttribute('aria-activedescendant', 'next'); break;
    case 'owner': current = false; break;
    case 'dialog': document.body.appendChild(document.createElement('div')).setAttribute('aria-modal', 'true'); break;
    case 'background': vi.spyOn(document, 'hasFocus').mockReturnValue(false); break;
  }
  expect(same(view, field)).toBe(false);
});

it('keeps keyboard focus through unrelated notification scroll but dismisses on actual movement and user exit', () => {
  const host = document.body.appendChild(document.createElement('div'));
  const root = createRoot(host);
  const pane = document.body.appendChild(document.createElement('div'));
  const anchor = pane.appendChild(document.createElement('button'));
  const notifications = document.body.appendChild(document.createElement('div'));
  notifications.className = 'toast-stack';
  notifications.setAttribute('aria-live', 'polite');
  notifications.style.position = 'fixed';
  const open = () => {
    act(() => { openGenericContextMenu({ x: 12, y: 50 }, anchor); });
    expect(document.activeElement?.closest('[role="menu"]')).not.toBeNull();
    return getContextMenuRequest()!.id;
  };
  try {
    act(() => root.render(createElement(ContextMenuHost)));
    const id = open();
    const item = document.activeElement;
    act(() => { notifications.dispatchEvent(new Event('scroll')); });
    expect(getContextMenuRequest()?.id).toBe(id);
    expect(document.activeElement).toBe(item);
    act(() => { notifications.dispatchEvent(new WheelEvent('wheel', { deltaY: 2 })); });
    expect(getContextMenuRequest()).toBeNull();
    for (const dismiss of [
      () => pane.dispatchEvent(new Event('scroll')),
      () => anchor.focus(),
      () => document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true })),
      () => notifications.dispatchEvent(new Event('pointerdown', { bubbles: true })),
      () => window.dispatchEvent(new Event('blur')),
    ]) {
      open();
      act(() => { dismiss(); });
      expect(getContextMenuRequest()).toBeNull();
    }
    notifications.append(pane);
    open();
    act(() => { notifications.dispatchEvent(new Event('scroll')); });
    expect(getContextMenuRequest()).toBeNull();
  } finally {
    act(() => { hideContextMenu(); root.unmount(); });
    notifications.remove();
    host.remove();
    pane.remove();
  }
});

interface FieldHarness {
  el: HTMLTextAreaElement;
  root: Root;
  container: HTMLDivElement;
  state: { value: string; changes: number };
}

const harnesses: FieldHarness[] = [];
const originalExecCommand = Object.getOwnPropertyDescriptor(document, 'execCommand');

function renderControlledField(initial: string): FieldHarness {
  const container = document.createElement('div');
  document.body.appendChild(container);
  const root = createRoot(container);
  const state = { value: initial, changes: 0 };
  function Field() {
    const [value, setValue] = useState(initial);
    state.value = value;
    return createElement('textarea', {
      value,
      'aria-label': 'Prompt',
      placeholder: 'Ask anything',
      onChange: (event: ChangeEvent<HTMLTextAreaElement>) => {
        state.changes += 1;
        setValue(event.target.value);
      },
    });
  }
  act(() => {
    root.render(createElement(Field));
  });
  const el = container.querySelector('textarea');
  if (!el) throw new Error('textarea not rendered');
  const harness = { el, root, container, state };
  harnesses.push(harness);
  return harness;
}

function installClipboard(initial: string) {
  let text = initial;
  const writeText = vi.fn(async (value: string) => {
    text = value;
  });
  const readText = vi.fn(async () => text);
  Object.defineProperty(navigator, 'clipboard', {
    configurable: true,
    value: { writeText, readText },
  });
  return {
    writeText,
    readText,
    get: () => text,
    set: (value: string) => {
      text = value;
    },
  };
}

function installExecCommand(impl: (command: string, value?: string) => boolean) {
  const calls: Array<{ command: string; value?: string }> = [];
  Object.defineProperty(document, 'execCommand', {
    configurable: true,
    writable: true,
    value: (command: string, _showUi?: boolean, value?: string) => {
      calls.push({ command, value });
      return impl(command, value);
    },
  });
  return calls;
}

function nativeSet(active: HTMLTextAreaElement, next: string, caret: number) {
  const descriptor = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value');
  descriptor?.set?.call(active, next);
  active.setSelectionRange(caret, caret);
  active.dispatchEvent(new Event('input', { bubbles: true }));
}

beforeEach(() => {
  Object.defineProperty(navigator, 'clipboard', { configurable: true, value: undefined });
});

afterEach(() => {
  delete (window as unknown as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__;
  for (const harness of harnesses.splice(0)) {
    act(() => harness.root.unmount());
    harness.container.remove();
  }
  document.body.innerHTML = '';
  if (originalExecCommand) {
    Object.defineProperty(document, 'execCommand', originalExecCommand);
  } else {
    delete (document as { execCommand?: unknown }).execCommand;
  }
  vi.restoreAllMocks();
});

describe('selection while the edit menu has focus', () => {
  let host: Root;
  afterEach(() => {
    act(() => { hideContextMenu(); host.unmount(); });
  });

  // jsdom does not create trusted WebView key or clipboard events. Drive
  // the capture handlers on the currently mounted menu only.
  function editMenu() {
    const { el, state } = renderControlledField('one 🦊 two');
    const events = vi.spyOn(document, 'addEventListener');
    host = createRoot(document.body.appendChild(document.createElement('div')));
    act(() => host.render(createElement(ContextMenuHost)));
    function open() {
      el.focus();
      el.setSelectionRange(4, 6, 'backward');
      act(() => openEditContextMenu(el, { x: 10, y: 20 }));
      expect(document.activeElement?.closest('#edit-context-menu')).not.toBeNull();
    }
    async function fire(name: string, init: Partial<KeyboardEvent> = {}) {
      const listener = events.mock.calls.filter(([type, , capture]) => name === type && capture === true).at(-1)?.[1];
      if (typeof listener !== 'function') throw new Error('Missing menu handler for ' + name);
      const setData = vi.fn();
      const preventDefault = vi.fn();
      const event = {
        isTrusted: true, cancelable: true, clipboardData: { setData }, preventDefault,
        target: name === 'selectstart' ? document.body : document.activeElement, stopPropagation: vi.fn(),
        metaKey: false, ctrlKey: false, getModifierState: () => false, ...init,
      } as Event;
      await act(async () => { listener.call(document, event); });
      return { preventDefault, setData };
    }
    return { el, state, open, fire };
  }

  it.each(['input', 'textarea'])('opens the edit menu only for fresh focused %s context keys', tag => {
    const clipboard = installClipboard('untouched');
    const { el } = editMenu();
    const field = tag === 'input' ? document.body.appendChild(document.createElement('input')) : el;
    field.value = el.value;
    field.focus();
    field.setSelectionRange(4, 6, 'backward');
    const send = (init: KeyboardEventInit) => {
      const key = new KeyboardEvent('keydown', { bubbles: true, cancelable: true, ...init });
      act(() => { field.dispatchEvent(key); });
      return key.defaultPrevented;
    };
    for (const trigger of [{ key: 'ContextMenu' }, { key: 'F10', shiftKey: true }]) {
      for (const flags of [{ ctrlKey: true }, { metaKey: true }, { altKey: true }, { modifierAltGraph: true },
        { isComposing: true }, { keyCode: 229 }]) {
        expect(send({ ...trigger, ...flags })).toBe(false);
        expect(getContextMenuRequest()).toBeNull();
      }
      expect(send({ ...trigger, repeat: true })).toBe(true);
      expect(getContextMenuRequest()).toBeNull();
      expect(send(trigger)).toBe(true);
      expect(getContextMenuRequest()?.menuId).toBe('edit-context-menu');
      expect(getContextMenuRequest()?.anchor).toBe(field);
      act(() => { document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true })); });
      expect(document.activeElement).toBe(field);
      expect([field.selectionStart, field.selectionEnd, field.selectionDirection]).toEqual([4, 6, 'backward']);
    }
    expect(send({ key: 'ContextMenu', shiftKey: true })).toBe(false);
    expect(send({ key: 'F10' })).toBe(false);
    expect(getContextMenuRequest()).toBeNull();
    expect(clipboard.readText).not.toHaveBeenCalled();
    expect(clipboard.writeText).not.toHaveBeenCalled();
  });

  it.each(['focus', 'hidden', 'inert', 'disabled', 'composing', 'background'])(
    'ignores an interrupted editor context key after %s', reason => {
      const { el } = editMenu();
      el.focus();
      if (reason === 'focus') document.body.appendChild(document.createElement('button')).focus();
      if (reason === 'hidden') el.setAttribute('aria-hidden', 'true');
      if (reason === 'inert') el.setAttribute('inert', '');
      if (reason === 'disabled') el.disabled = true;
      if (reason === 'composing') el.dataset.composing = 'true';
      if (reason === 'background') vi.spyOn(document, 'hasFocus').mockReturnValue(false);
      const previous = document.activeElement;
      const event = new KeyboardEvent('keydown', { key: 'F10', shiftKey: true, bubbles: true, cancelable: true });
      act(() => { el.dispatchEvent(event); });
      expect(event.defaultPrevented).toBe(false);
      expect(document.activeElement).toBe(previous);
      expect(getContextMenuRequest()).toBeNull();
    });

  it.each(['ctrlKey', 'metaKey'] as const)('keeps the menu through %s and runs only the chosen field action', async modifier => {
    const clipboard = installClipboard('untouched');
    const { el, state, open, fire } = editMenu();
    const press = (key: string, extras = {}) => fire('keydown', { key, [modifier]: true, ...extras });
    open();
    const menu = getContextMenuRequest();
    await press(modifier === 'ctrlKey' ? 'Control' : 'Meta');
    await press('a', { isComposing: true });
    await press('c', { keyCode: 229 });
    await press('a', { isTrusted: false });
    await press('a', { repeat: true });
    expect(getContextMenuRequest()).toBe(menu);
    expect([el.selectionStart, el.selectionEnd]).toEqual([4, 6]);
    expect((await press('c')).preventDefault).toHaveBeenCalledOnce();
    expect(clipboard.writeText).toHaveBeenCalledExactlyOnceWith('🦊');
    expect(document.activeElement).toBe(el);
    open();
    expect((await press('a')).preventDefault).toHaveBeenCalledOnce();
    expect([el.selectionStart, el.selectionEnd]).toEqual([0, el.value.length]);
    expect(document.activeElement).toBe(el);
    open();
    expect((await press('f')).preventDefault).not.toHaveBeenCalled();
    expect(getContextMenuRequest()).toBeNull();
    expect(state.changes).toBe(0);
    expect(clipboard.readText).not.toHaveBeenCalled();
  });

  it('exposes selection only on the registered field and retires stale menu actions', () => {
    const clipboard = installClipboard('untouched');
    editMenu();
    const field = document.body.appendChild(document.createElement('input'));
    field.className = 'find-input';
    field.value = 'chosen';
    const open = () => {
      act(() => { field.focus(); field.setSelectionRange(1, 3); openEditContextMenu(field, { x: 10, y: 20 }); });
      return document.querySelector<HTMLButtonElement>('[data-menu-item="select-match"]');
    };
    expect(open()).toBeNull();
    const select = vi.fn();
    const cancel = bindFindSelection(field, () => select);
    const obsolete = open()!;
    expect(obsolete.textContent).toContain('Select match in transcript');
    const next = vi.fn();
    const release = bindFindSelection(field, () => next);
    cancel();
    act(() => obsolete.click());
    expect(select).not.toHaveBeenCalled();
    expect(next).not.toHaveBeenCalled();
    const stale = open()!;
    field.dispatchEvent(new Event('input'));
    act(() => stale.click());
    expect(next).not.toHaveBeenCalled();
    const item = open()!;
    act(() => item.click());
    expect(next).toHaveBeenCalledOnce();
    expect(document.activeElement).toBe(field);
    expect([field.value, field.selectionStart, field.selectionEnd]).toEqual(['chosen', 1, 3]);
    release();
    expect(open()).toBeNull();
    expect(clipboard.writeText).not.toHaveBeenCalled();
    expect(clipboard.readText).not.toHaveBeenCalled();
  });

  it('uses native clipboard data and respects a changed owner or a focus redirection', async () => {
    const clipboard = installClipboard('untouched');
    const { el, state, open, fire } = editMenu();
    el.readOnly = true;
    let revision = 0;
    const release = bindFieldPaste(el, { owner: {}, revision: () => revision });
    open();
    expect((await fire('copy')).setData).toHaveBeenCalledExactlyOnceWith('text/plain', '🦊');
    open();
    await fire('selectstart');
    expect([el.selectionStart, el.selectionEnd]).toEqual([0, el.value.length]);
    open();
    revision++;
    expect((await fire('copy')).setData).not.toHaveBeenCalled();
    open();
    revision++;
    await fire('selectstart');
    expect([el.selectionStart, el.selectionEnd]).toEqual([4, 6]);
    open();
    const other = document.body.appendChild(document.createElement('input'));
    el.addEventListener('focus', () => other.focus(), { once: true });
    await fire('selectstart');
    expect(document.activeElement).toBe(other);
    expect([el.selectionStart, el.selectionEnd]).toEqual([4, 6]);
    expect(clipboard.writeText).not.toHaveBeenCalled();
    expect(state.changes).toBe(0);
    release();
  });

  it('does not copy a covered field or restore an old range after a field revision', async () => {
    const clipboard = installClipboard('untouched');
    const { el, open, fire } = editMenu();
    open();
    el.setAttribute('aria-hidden', 'true');
    await fire('keydown', { key: 'c', metaKey: true });
    expect(clipboard.writeText).not.toHaveBeenCalled();
    el.removeAttribute('aria-hidden');
    open();
    act(() => nativeSet(el, 'changed editor', 2));
    await fire('keydown', { key: 'Escape' });
    expect(document.activeElement).not.toBe(el);
    expect([el.selectionStart, el.selectionEnd]).toEqual([2, 2]);
    open();
    await fire('keydown', { key: 'Escape' });
    expect(document.activeElement).toBe(el);
    expect([el.selectionStart, el.selectionEnd, el.selectionDirection]).toEqual([4, 6, 'backward']);
  });

  function searchMenu() {
    const { fire } = editMenu();
    const field = document.body.appendChild(document.createElement('input'));
    field.type = 'search';
    field.value = 'Review file';
    const open = () => {
      act(() => {
        field.focus();
        field.setSelectionRange(1, 4, 'backward');
        openEditContextMenu(field, { x: 10, y: 20 });
      });
      expect(document.activeElement?.closest('#edit-context-menu')).not.toBeNull();
    };
    return { field, open, fire };
  }

  function pickerMenu(controls = 'command-palette-listbox') {
    const { field, open, fire } = searchMenu();
    const panel = document.body.appendChild(document.createElement('div'));
    panel.className = 'palette-panel';
    panel.setAttribute('role', 'dialog');
    panel.setAttribute('aria-modal', 'true');
    field.className = 'palette-search-input';
    field.setAttribute('aria-controls', controls);
    field.setAttribute('aria-label', 'Search commands');
    panel.append(field);
    return { field, panel, open, fire };
  }

  it.each([false, true])('returns a search shortcut to its exact selection after the edit menu (Mac %s)', async mac => {
    vi.spyOn(navigator, 'platform', 'get').mockReturnValue(mac ? 'MacIntel' : 'Win32');
    const clipboard = installClipboard('unused');
    const { field, open, fire } = pickerMenu(mac ? 'quick-open-list' : 'command-palette-listbox');
    const mod = { metaKey: mac, ctrlKey: !mac };
    const press = (key: string, extra: Partial<KeyboardEvent> = {}) => fire('keydown', { ...mod, key, ...extra });
    open();
    const menu = getContextMenuRequest();
    await press(mac ? 'Meta' : 'Control');
    await press('Shift', { shiftKey: true });
    await press('K', { isComposing: true });
    await press('K', { keyCode: 229 });
    await press('K', { getModifierState: key => key === 'AltGraph' });
    await press('K', { defaultPrevented: true });
    await press('Dead', { code: 'KeyK' });
    expect(getContextMenuRequest()).toBe(menu);
    expect((await press('K', { code: 'KeyK', shiftKey: true })).preventDefault).toHaveBeenCalledOnce();
    expect(getContextMenuRequest()).toBeNull();
    expect(document.activeElement).toBe(field);
    expect([field.value, field.selectionStart, field.selectionEnd, field.selectionDirection])
      .toEqual(['Review file', 1, 4, 'backward']);
    for (const key of ['x', 'v', 'y', 'z', 'Backspace', 'ArrowLeft']) {
      open();
      expect((await press(key)).preventDefault).not.toHaveBeenCalled();
      expect(getContextMenuRequest()).toBeNull();
      expect(document.activeElement).not.toBe(field);
    }
    open();
    expect((await press('a')).preventDefault).toHaveBeenCalledOnce();
    expect(document.activeElement).toBe(field);
    expect([field.selectionStart, field.selectionEnd]).toEqual([0, field.value.length]);
    open();
    expect((await press('c')).preventDefault).toHaveBeenCalledOnce();
    expect(clipboard.writeText).toHaveBeenCalledExactlyOnceWith('evi');
    expect(clipboard.readText).not.toHaveBeenCalled();
  });

  it.each([
    'hidden', 'covered', 'inert', 'readonly', 'replacement', 'reparented', 'other search',
    'other list', 'new direction', 'changed selection', 'changed owner', 'revision', 'background',
  ])('rejects stale picker focus on edit-menu dismissal after %s', async reason => {
    const { field, panel, open, fire } = pickerMenu();
    const other = document.body.appendChild(document.createElement('div'));
    const replacement = field.cloneNode() as HTMLInputElement;
    open();
    switch (reason) {
      case 'hidden': panel.hidden = true; break;
      case 'covered': other.setAttribute('aria-modal', 'true'); break;
      case 'inert': panel.setAttribute('inert', ''); break;
      case 'readonly': field.readOnly = true; break;
      case 'replacement': field.replaceWith(replacement); break;
      case 'reparented': {
        const copy = panel.cloneNode();
        copy.appendChild(field);
        panel.replaceWith(copy);
        break;
      }
      case 'other search': field.setAttribute('aria-label', 'Search projects'); break;
      case 'other list': field.setAttribute('aria-controls', 'quick-open-list'); break;
      case 'new direction': field.setSelectionRange(1, 4, 'forward'); break;
      case 'changed selection': field.setSelectionRange(0, 2, 'backward'); break;
      case 'changed owner': bindFieldPaste(field, { owner: {} }); break;
      case 'revision': field.dispatchEvent(new Event('input')); break;
      case 'background': vi.spyOn(document, 'hasFocus').mockReturnValue(false); break;
    }
    const range = [field.selectionStart, field.selectionEnd, field.selectionDirection];
    expect((await fire('keydown', { key: 'p', ctrlKey: true })).preventDefault).toHaveBeenCalledOnce();
    expect(getContextMenuRequest()).toBeNull();
    expect(document.activeElement).not.toBe(field);
    expect(document.activeElement).not.toBe(replacement);
    expect([field.selectionStart, field.selectionEnd, field.selectionDirection]).toEqual(range);
  });

  it('excludes other palette-styled dialogs from search-specific menu shortcuts', async () => {
    const { field, open, fire } = pickerMenu('queue-list');
    open();
    expect((await fire('keydown', { key: 'p', ctrlKey: true })).preventDefault).not.toHaveBeenCalled();
    expect(getContextMenuRequest()).toBeNull();
    expect(document.activeElement).not.toBe(field);
  });

  function filterMenu() {
    const { field, open, fire } = searchMenu();
    const panel = document.body.appendChild(document.createElement('div'));
    panel.dataset.filesPanel = 'open';
    panel.dataset.filesWorkspace = '/sample';
    const frame = panel.appendChild(document.createElement('div'));
    frame.className = 'search-field files-filter';
    field.className = 'search-field-input';
    field.setAttribute('role', 'combobox');
    field.setAttribute('aria-controls', 'matching-files');
    field.setAttribute('aria-label', 'Filter workspace files');
    frame.append(field);
    return { field, panel, frame, open, fire };
  }

  it.each([false, true])('returns the live Files filter before a workbench shortcut (Mac %s)', async mac => {
    vi.spyOn(navigator, 'platform', 'get').mockReturnValue(mac ? 'MacIntel' : 'Win32');
    const clipboard = installClipboard('untouched');
    const { field, open, fire } = filterMenu();
    const press = (key: string, extra = {}) => fire('keydown', { key, metaKey: mac, ctrlKey: !mac, ...extra });
    open();
    const request = getContextMenuRequest();
    await press(mac ? 'Meta' : 'Control');
    await press('Shift', { shiftKey: true });
    await press('p', { isComposing: true });
    await press('p', { keyCode: 229 });
    await press('Dead', { code: 'KeyP' });
    await press('p', { getModifierState: () => true });
    expect(getContextMenuRequest()).toBe(request);
    expect((await press('K', { code: 'KeyK', shiftKey: true })).preventDefault).not.toHaveBeenCalled();
    expect(getContextMenuRequest()).toBeNull();
    expect(document.activeElement).toBe(field);
    expect([field.value, field.selectionStart, field.selectionEnd, field.selectionDirection])
      .toEqual(['Review file', 1, 4, 'backward']);
    field.removeAttribute('aria-controls');
    open();
    expect((await fire('keydown', { key: 'F8' })).preventDefault).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(field);
    for (const key of ['x', 'v', 'y', 'z', 'Backspace', 'ArrowLeft']) {
      open();
      expect((await press(key)).preventDefault).not.toHaveBeenCalled();
      expect(document.activeElement).not.toBe(field);
    }
    open();
    expect((await press('c')).preventDefault).toHaveBeenCalledOnce();
    expect(clipboard.writeText).toHaveBeenCalledExactlyOnceWith('evi');
    expect(clipboard.readText).not.toHaveBeenCalled();
    open();
    expect((await press('a')).preventDefault).toHaveBeenCalledOnce();
    expect([field.selectionStart, field.selectionEnd]).toEqual([0, field.value.length]);
  });

  it.each(['hidden', 'parked', 'modal', 'workspace', 'list', 'frame', 'replacement', 'direction', 'revision',
    'owner', 'redirect', 'edit on focus'])('blocks a stale Files menu key after %s', async reason => {
    vi.spyOn(navigator, 'platform', 'get').mockReturnValue('Win32');
    const { field, panel, frame, open, fire } = filterMenu();
    const other = document.body.appendChild(document.createElement('button'));
    open();
    switch (reason) {
      case 'hidden': panel.hidden = true; break;
      case 'parked': panel.dataset.filesPanel = 'closed'; break;
      case 'modal': other.setAttribute('aria-modal', 'true'); break;
      case 'workspace': panel.dataset.filesWorkspace = '/next'; break;
      case 'list': field.setAttribute('aria-controls', 'other-files'); break;
      case 'frame': {
        const copy = frame.cloneNode();
        copy.appendChild(field);
        frame.replaceWith(copy);
        break;
      }
      case 'replacement': field.replaceWith(field.cloneNode()); break;
      case 'direction': field.setSelectionRange(1, 4, 'forward'); break;
      case 'revision': field.dispatchEvent(new Event('input')); break;
      case 'owner': bindFieldPaste(field, { owner: {} }); break;
      case 'redirect': field.addEventListener('focus', () => { other.focus(); }, { once: true }); break;
      case 'edit on focus':
        field.addEventListener('focus', () => { field.dispatchEvent(new Event('input')); }, { once: true });
        break;
    }
    expect((await fire('keydown', { key: 'p', ctrlKey: true })).preventDefault).toHaveBeenCalledOnce();
    expect(getContextMenuRequest()).toBeNull();
    if (reason === 'redirect') expect(document.activeElement).toBe(other);
    if (reason !== 'edit on focus') expect(document.activeElement).not.toBe(field);
  });

  it.each([false, true])('keeps the edit range when React repeats the search type (observer delivered %s)', async delivered => {
    const clipboard = installClipboard('untouched');
    const { field, open, fire } = searchMenu();
    open();
    field.type = 'search';
    if (delivered) await Promise.resolve();
    await fire('keydown', { key: 'Escape' });
    expect(document.activeElement).toBe(field);
    expect([field.selectionStart, field.selectionEnd, field.selectionDirection]).toEqual([1, 4, 'backward']);
    open();
    field.type = 'search';
    if (delivered) await Promise.resolve();
    field.addEventListener('focus', () => { field.type = 'search'; }, { once: true });
    await fire('keydown', { key: 'a', ctrlKey: true });
    expect(document.activeElement).toBe(field);
    expect([field.selectionStart, field.selectionEnd, field.value]).toEqual([0, 11, 'Review file']);
    expect(clipboard.readText).not.toHaveBeenCalled();
    expect(clipboard.writeText).not.toHaveBeenCalled();
  });

  it.each([false, true])('retires a transient type or access change even after a matching write (observer delivered %s)', async delivered => {
    const { field, open, fire } = searchMenu();
    for (const change of [
      () => { field.type = 'password'; field.type = 'search'; },
      () => { field.disabled = true; field.disabled = false; },
      () => { field.readOnly = true; field.readOnly = false; },
    ]) {
      open();
      change();
      field.type = 'search';
      field.setSelectionRange(1, 4, 'backward');
      if (delivered) await Promise.resolve();
      await fire('keydown', { key: 'Escape' });
      expect(document.activeElement).not.toBe(field);
    }
  });

  it('never restores across a changed selection, owner or replacement input after an identical type write', async () => {
    const { field, open, fire } = searchMenu();
    open();
    field.type = 'search';
    field.setSelectionRange(2, 5, 'backward');
    await fire('keydown', { key: 'Escape' });
    expect(document.activeElement).not.toBe(field);
    expect([field.selectionStart, field.selectionEnd]).toEqual([2, 5]);
    open();
    field.type = 'search';
    const release = bindFieldPaste(field, { owner: {} });
    await fire('keydown', { key: 'Escape' });
    expect(document.activeElement).not.toBe(field);
    release();
    open();
    field.type = 'search';
    const replacement = field.cloneNode() as HTMLInputElement;
    field.replaceWith(replacement);
    replacement.setSelectionRange(1, 4, 'backward');
    await fire('keydown', { key: 'Escape' });
    expect(document.activeElement).not.toBe(replacement);
  });
});

describe('editable target detection + labels', () => {
  it('recognises textareas and text-like inputs, not checkboxes or number inputs', () => {
    const textarea = document.createElement('textarea');
    const text = document.createElement('input');
    text.type = 'text';
    const search = document.createElement('input');
    search.type = 'search';
    const email = document.createElement('input');
    email.type = 'email';
    const password = document.createElement('input');
    password.type = 'password';
    const checkbox = document.createElement('input');
    checkbox.type = 'checkbox';
    const number = document.createElement('input');
    number.type = 'number';
    expect(isTextField(textarea)).toBe(true);
    expect(isTextField(text)).toBe(true);
    expect(isTextField(search)).toBe(true);
    expect(isTextField(email)).toBe(true);
    expect(isTextField(password)).toBe(true);
    expect(isTextField(checkbox)).toBe(false);
    expect(isTextField(number)).toBe(false);
    expect(isTextField(null)).toBe(false);
    expect(isTextField(document.createElement('div'))).toBe(false);
  });

  it('labels fields from aria-label, placeholder or name', () => {
    const labelled = document.createElement('input');
    labelled.setAttribute('aria-label', 'Search sessions');
    labelled.placeholder = 'Ignored placeholder';
    expect(fieldLabel(labelled)).toBe('Search sessions');
    const placeholder = document.createElement('input');
    placeholder.placeholder = 'Search models…';
    expect(fieldLabel(placeholder)).toBe('Search models…');
    const nameOnly = document.createElement('input');
    nameOnly.setAttribute('name', 'query');
    expect(fieldLabel(nameOnly)).toBe('query');
    expect(fieldLabel(document.createElement('input'))).toBe('Text field');
    const long = document.createElement('input');
    long.setAttribute('aria-label', 'x'.repeat(80));
    expect(fieldLabel(long).length).toBe(48);
    expect(fieldLabel(long).endsWith('…')).toBe(true);
  });

  it('reads and clamps the current selection (including reversed selections)', () => {
    const { el } = renderControlledField('hello world');
    el.focus();
    el.setSelectionRange(2, 7);
    const selection = readFieldSelection(el);
    expect(selection).toMatchObject({ start: 2, end: 7, text: 'llo w', value: 'hello world' });
  });
});

describe('React-controlled Cut / Copy / Paste / Select all (input-event fallback)', () => {
  it('inserts pasted text at the caret and updates React state', async () => {
    const clipboard = installClipboard(' there');
    const { el, state } = renderControlledField('hello world');
    el.focus();
    el.setSelectionRange(5, 5);
    let outcome: string | undefined;
    await act(async () => {
      outcome = await pasteIntoField(el, { start: 5, end: 5 });
    });
    expect(outcome).toBe('ok');
    expect(clipboard.readText).toHaveBeenCalled();
    expect(el.value).toBe('hello there world');
    expect(state.value).toBe('hello there world');
    expect(state.changes).toBe(1);
    expect(el.selectionStart).toBe(11);
    expect(el.selectionEnd).toBe(11);
  });

  it('pastes over a selection and keeps the caret after the inserted text', async () => {
    installClipboard('brave');
    const { el, state } = renderControlledField('hello world');
    el.focus();
    el.setSelectionRange(6, 11);
    let outcome: string | undefined;
    await act(async () => {
      outcome = await pasteIntoField(el, { start: 6, end: 11 });
    });
    expect(outcome).toBe('ok');
    expect(el.value).toBe('hello brave');
    expect(state.value).toBe('hello brave');
    expect(el.selectionStart).toBe(11);
  });

  it('reports an empty clipboard without changing the field (never fakes a paste)', async () => {
    installClipboard('');
    const { el, state } = renderControlledField('hello');
    let outcome: string | undefined;
    await act(async () => {
      outcome = await pasteIntoField(el, { start: 0, end: 0 });
    });
    expect(outcome).toBe('empty');
    expect(el.value).toBe('hello');
    expect(state.value).toBe('hello');
    expect(state.changes).toBe(0);
  });

  it('fails honestly when the clipboard is unreadable and native paste is blocked', async () => {
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: { readText: vi.fn(async () => Promise.reject(new Error('denied'))) },
    });
    installExecCommand(() => false);
    const { el, state } = renderControlledField('hello');
    await expect(readClipboardText()).resolves.toBeNull();
    let outcome: string | undefined;
    await act(async () => {
      outcome = await pasteIntoField(el, { start: 0, end: 0 });
    });
    expect(outcome).toBe('failed');
    expect(el.value).toBe('hello');
    expect(state.value).toBe('hello');
  });

  it('pastes through the Tauri host command first when running inside the app', async () => {
    const invoke = vi.fn(async (command: string) =>
      command === 'read_clipboard_text' ? ' host-clipboard ' : null,
    );
    (window as unknown as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__ = { invoke };
    const readText = vi.fn(async () => 'from-navigator');
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: { readText },
    });
    const { el, state } = renderControlledField('hello');
    let outcome: string | undefined;
    await act(async () => {
      outcome = await pasteIntoField(el, { start: 5, end: 5 });
    });
    expect(outcome).toBe('ok');
    expect(invoke).toHaveBeenCalledWith('read_clipboard_text', {}, undefined);
    expect(readText).not.toHaveBeenCalled();
    expect(el.value).toBe('hello host-clipboard ');
    expect(state.value).toBe('hello host-clipboard ');
  });

  it('falls back to navigator.clipboard when the Tauri host command rejects', async () => {
    const invoke = vi.fn(async () => Promise.reject('clipboard offline'));
    (window as unknown as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__ = { invoke };
    installClipboard(' fallback');
    const { el, state } = renderControlledField('hello');
    let outcome: string | undefined;
    await act(async () => {
      outcome = await pasteIntoField(el, { start: 5, end: 5 });
    });
    expect(outcome).toBe('ok');
    expect(invoke).toHaveBeenCalledWith('read_clipboard_text', {}, undefined);
    expect(el.value).toBe('hello fallback');
    expect(state.value).toBe('hello fallback');
  });

  it('uses the cached clipboard text when the live read is unavailable', async () => {
    installClipboard('');
    const { el, state } = renderControlledField('hello');
    let outcome: string | undefined;
    await act(async () => {
      outcome = await pasteIntoField(el, { start: 5, end: 5 }, ' world');
    });
    expect(outcome).toBe('ok');
    expect(el.value).toBe('hello world');
    expect(state.value).toBe('hello world');
  });

  it('copies the selection without changing the value', async () => {
    const clipboard = installClipboard('');
    const { el, state } = renderControlledField('hello world');
    el.focus();
    el.setSelectionRange(0, 5);
    let copied: boolean | undefined;
    await act(async () => {
      copied = await copyFieldSelection(el, { start: 0, end: 5 });
    });
    expect(copied).toBe(true);
    expect(clipboard.get()).toBe('hello');
    expect(el.value).toBe('hello world');
    expect(state.changes).toBe(0);
  });

  it('cuts the selection: copies it, deletes it through React input and updates state', async () => {
    const clipboard = installClipboard('');
    const { el, state } = renderControlledField('hello world');
    el.focus();
    el.setSelectionRange(0, 6);
    let cut: boolean | undefined;
    await act(async () => {
      cut = await cutFieldSelection(el, { start: 0, end: 6 });
    });
    expect(cut).toBe(true);
    expect(clipboard.get()).toBe('hello ');
    expect(el.value).toBe('world');
    expect(state.value).toBe('world');
    expect(state.changes).toBe(1);
    expect(el.selectionStart).toBe(0);
  });

  it('does not delete anything when copying to the clipboard fails', async () => {
    installClipboard('');
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: { writeText: vi.fn(async () => Promise.reject(new Error('denied'))) },
    });
    const { el, state } = renderControlledField('hello world');
    el.focus();
    el.setSelectionRange(0, 5);
    let cut: boolean | undefined;
    await act(async () => {
      cut = await cutFieldSelection(el, { start: 0, end: 5 });
    });
    expect(cut).toBe(false);
    expect(el.value).toBe('hello world');
    expect(state.value).toBe('hello world');
  });

  it('Select all selects the full field and Delete removes it with React state in sync', () => {
    const { el, state } = renderControlledField('hello world');
    act(() => {
      selectAllField(el);
    });
    expect(document.activeElement).toBe(el);
    expect(el.selectionStart).toBe(0);
    expect(el.selectionEnd).toBe(11);
    act(() => {
      deleteFieldRange(el, { start: 0, end: 11 });
    });
    expect(el.value).toBe('');
    expect(state.value).toBe('');
  });

  it('setFieldValue updates React state through the native setter (fallback path)', () => {
    const { el, state } = renderControlledField('abc');
    act(() => {
      setFieldValue(el, 'xyz', 1);
    });
    expect(el.value).toBe('xyz');
    expect(state.value).toBe('xyz');
    expect(el.selectionStart).toBe(1);
    expect(el.selectionEnd).toBe(1);
  });
});

describe('native execCommand path (undo-friendly)', () => {
  it('prefers insertText/delete commands and still updates React state', () => {
    const clipboard = installClipboard('');
    const calls = installExecCommand((command, value) => {
      const active = document.activeElement;
      if (!(active instanceof HTMLTextAreaElement)) return false;
      const start = active.selectionStart ?? 0;
      const end = active.selectionEnd ?? start;
      if (command === 'insertText') {
        const insert = value ?? '';
        nativeSet(active, `${active.value.slice(0, start)}${insert}${active.value.slice(end)}`, start + insert.length);
        return true;
      }
      if (command === 'delete') {
        nativeSet(active, `${active.value.slice(0, start)}${active.value.slice(end)}`, start);
        return true;
      }
      return false;
    });

    const { el, state } = renderControlledField('hello world');
    el.focus();
    el.setSelectionRange(6, 11);
    act(() => {
      insertFieldText(el, { start: 6, end: 11 }, 'there');
    });
    expect(calls.some((entry) => entry.command === 'insertText' && entry.value === 'there')).toBe(true);
    expect(el.value).toBe('hello there');
    expect(state.value).toBe('hello there');

    el.setSelectionRange(0, 5);
    act(() => {
      deleteFieldRange(el, { start: 0, end: 5 });
    });
    expect(calls.some((entry) => entry.command === 'delete')).toBe(true);
    expect(el.value).toBe(' there');
    expect(state.value).toBe(' there');
    expect(clipboard.get()).toBe('');
  });

  it('falls back to the input-event path when insertText is rejected', () => {
    const calls = installExecCommand(() => false);
    const { el, state } = renderControlledField('hello');
    el.focus();
    el.setSelectionRange(5, 5);
    act(() => {
      insertFieldText(el, { start: 5, end: 5 }, '!');
    });
    expect(calls.length).toBeGreaterThan(0);
    expect(el.value).toBe('hello!');
    expect(state.value).toBe('hello!');
  });
});

describe('link / code / message extraction helpers', () => {
  it('finds the nearest external http(s)/mailto link and resolves its href', () => {
    document.body.innerHTML =
      '<a id="ext" href="https://example.com/docs?x=1"><span id="inner">Docs</span></a>' +
      '<a id="rel" href="/settings">Settings</a>' +
      '<a id="js" href="javascript:alert(1)">Bad</a>' +
      '<a id="mail" href="mailto:hi@example.com">Mail</a>';
    const inner = document.getElementById('inner');
    expect(findExternalLink(inner)?.href).toBe('https://example.com/docs?x=1');
    expect(findExternalLink(document.getElementById('ext'))?.anchor.id).toBe('ext');
    expect(findExternalLink(document.getElementById('rel'))).toBeNull();
    expect(findExternalLink(document.getElementById('js'))).toBeNull();
    expect(findExternalLink(document.getElementById('mail'))?.href).toBe('mailto:hi@example.com');
    expect(findExternalLink(document.body)).toBeNull();
  });

  it('extracts code-block text and message text selection', () => {
    document.body.innerHTML =
      '<div class="md-code"><button data-code-copy>Copy</button><pre><code>const x = 1;\nconsole.log(x);\n</code></pre></div>' +
      '<div class="turn-bubble">Hello <strong>world</strong></div>';
    const codeTarget = document.querySelector('code');
    expect(findCodeBlockText(codeTarget)).toBe('const x = 1;\nconsole.log(x);');
    expect(findCodeBlockText(document.querySelector('button'))).toBe('const x = 1;\nconsole.log(x);');
    expect(findCodeBlockText(document.body)).toBe('');
    const bubble = document.querySelector('.turn-bubble');
    if (!bubble) throw new Error('bubble missing');
    expect(selectElementText(bubble)).toBe(true);
    expect(window.getSelection()?.toString()).toBe('Hello world');
  });

  it('derives a pointer position from an element rect', () => {
    const el = document.createElement('button');
    document.body.appendChild(el);
    el.getBoundingClientRect = () =>
      ({ left: 100, top: 200, right: 220, bottom: 232, width: 120, height: 32, x: 100, y: 200, toJSON: () => ({}) }) as DOMRect;
    expect(pointFromElement(el)).toEqual({ x: 116, y: 232 });
  });
});
