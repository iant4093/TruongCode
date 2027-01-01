// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import { pasteIntoField, setFieldValue } from '../lib/fieldEdit';
import { loadQueueStore, queueForSession } from '../lib/followups';
import { draftStorageKey, loadDrafts, saveDrafts } from '../lib/drafts';
import * as clipboardApi from '../lib/clipboard';
import { PREFS_STORAGE_KEY } from '../lib/preferences';
import { MAX_ATTACHMENT_COUNT } from '../lib/attachments';
import { MAX_CONTEXT_BYTES } from '../lib/localContext';
import { session, snapshot, SESSION_ID, SESSION_ID_2 } from './fixtures';

const bridge = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => bridge);
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));

let host: HTMLElement;
let root: Root;
const originalScroll = Element.prototype.scrollIntoView;
const get = (selector: string) => host.querySelector<HTMLElement>(selector)!;
const field = () => get('.composer-input') as HTMLTextAreaElement;
const card = () => get('[data-testid="composer-local-context"]');
const click = (selector: string) => act(async () => get(selector).click());
const key = (key: string, init: KeyboardEventInit = {}) => act(async () => {
  field().dispatchEvent(new KeyboardEvent('keydown', { key, code: key, cancelable: true, bubbles: true, ...init }));
});
const send = () => bridge.invoke.mock.calls.filter(([name]) => name === 'send_prompt' || name === 'steer_prompt');
const edit = (text: string) => act(async () => {
  field().focus();
  setFieldValue(field(), text, text.length);
});
const medium = ('line 🪴 starts\n').repeat(1500) + 'finish';
const large = 'actual clipboard body\r\n'.repeat(3100) + 'literal @session:unknown';
const draft = () => loadDrafts()[draftStorageKey(SESSION_ID)];

function clipboard(text = '') {
  const values = new Map([['text/plain', text]]);
  return { files: [], types: ['text/plain'],
    getData: (type: string) => values.get(type) ?? '',
    setData: (type: string, value: string) => values.set(type, value),
  };
}
async function dispatch(type: 'paste' | 'copy' | 'cut', data: ReturnType<typeof clipboard>) {
  const event = new Event(type, { bubbles: true, cancelable: true });
  Object.defineProperty(event, 'clipboardData', { value: data });
  await act(async () => { field().dispatchEvent(event); });
  if (type === 'paste' && !event.defaultPrevented) {
    // Simulate the browser's one native edit, preserving the original range.
    await act(async () => {
      const el = field();
      el.setRangeText(data.getData('text/plain'), el.selectionStart, el.selectionEnd, 'end');
      el.dispatchEvent(new InputEvent('input', { bubbles: true, inputType: 'insertFromPaste' }));
    });
  }
  return event.defaultPrevented;
}

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  localStorage.clear();
  Element.prototype.scrollIntoView = vi.fn();
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
});

async function mount(busy = false, reject = false, anotherChat = false) {
  const other = session({ id: SESSION_ID_2, title: 'Another draft' });
  const sessions = anotherChat ? [session(), other] : [session()];
  bridge.invoke.mockReset().mockImplementation(async (name) => {
    switch (name) {
      case 'load_session':
      case 'open_session_anywhere':
        if (!anotherChat) throw new Error('Unexpected session change');
        return snapshot({ session: other, sessions });
      case 'bootstrap': return snapshot({ sessions, busy, running_session_id: busy ? SESSION_ID : null,
        running_session_ids: busy ? [SESSION_ID] : [] });
      case 'send_prompt':
        if (reject) throw new Error('untrusted native rejection');
        return { session_id: SESSION_ID };
      case 'steer_prompt': return { session_id: SESSION_ID, message_id: 'steer' };
      case 'get_home_overview': return { workspace_path: '/work/demo', sessions: [], projects: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_empty_sessions':
      case 'list_projects':
      case 'pending_questions':
      case 'pending_secret_requests': return [];
      default: throw new Error('Unexpected host command');
    }
  });
  await act(async () => root.render(createElement(App)));
}

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  Element.prototype.scrollIntoView = originalScroll;
  localStorage.clear();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const plainItem = () => document.querySelector<HTMLButtonElement>('#edit-context-menu [data-menu-item="paste-plain"]')!;
async function pressPlain(extra: KeyboardEventInit = {}) {
  const event = new KeyboardEvent('keydown', {
    bubbles: true, cancelable: true, key: 'V', code: 'KeyV', ctrlKey: true, shiftKey: true, ...extra,
  });
  await act(async () => { field().dispatchEvent(event); });
  return event.defaultPrevented;
}

it.each(['keyboard', 'menu'])('inserts large plain clipboard text at the selection via %s with one reversible edit', async (route) => {
  await mount();
  await edit('before MARK after');
  field().setSelectionRange(7, 11, 'backward');
  const read = vi.spyOn(clipboardApi, 'readClipboardText').mockResolvedValueOnce(large);
  if (route === 'keyboard') expect(await pressPlain()).toBe(true);
  else {
    await key('F10', { shiftKey: true });
    expect(plainItem().disabled).toBe(false);
    expect(read).not.toHaveBeenCalled();
    await act(async () => plainItem().click());
  }
  const inserted = large.replaceAll('\r\n', '\n');
  const expected = 'before ' + inserted + ' after';
  expect(field().value).toBe(expected);
  expect(get('.composer-text-tools').textContent).toContain('won’t be saved or queued');
  expect(document.activeElement).toBe(field());
  expect([field().selectionStart, field().selectionEnd]).toEqual([7 + inserted.length, 7 + inserted.length]);
  expect(card()).toBeNull();
  expect(draft()).toBe('before MARK after');
  await key('z', { ctrlKey: true });
  expect(field().value).toBe('before MARK after');
  expect([field().selectionStart, field().selectionEnd, field().selectionDirection]).toEqual([7, 11, 'backward']);
  await key('y', { ctrlKey: true });
  expect(field().value).toBe(expected);
  expect(read).toHaveBeenCalledOnce();
  expect(send()).toEqual([]);
  expect(loadQueueStore()).toEqual({});
  expect(JSON.stringify(localStorage)).not.toContain('actual clipboard body');
});

it('handles one held gesture even if a WebView also delivers a native paste with files', async () => {
  await mount();
  await edit('before MARK after');
  field().setSelectionRange(7, 11);
  let finish!: (text: string) => void;
  const read = vi.spyOn(clipboardApi, 'readClipboardText').mockImplementationOnce(
    () => new Promise<string>(resolve => { finish = resolve; }),
  );
  expect(await pressPlain()).toBe(true);
  const native = clipboard('native');
  Object.assign(native, { files: [new File(['preview'], 'preview.png', { type: 'image/png' })],
    types: ['Files', 'text/plain'] });
  expect(await dispatch('paste', native)).toBe(true);
  expect(await pressPlain({ repeat: true })).toBe(true);
  expect(read).toHaveBeenCalledOnce();
  await act(async () => finish('replacement'));
  expect(field().value).toBe('before replacement after');
  expect(get('[data-testid="composer-attachments"]')).toBeNull();
  expect(send()).toEqual([]);
});

it('keeps a literal mention when the original staged file is removed', async () => {
  await mount();
  await edit('Compare ');
  await dispatch('paste', clipboard(large));
  await click('.composer-attachment-name');
  const token = '@pasted-text-1.txt ';
  field().setSelectionRange(8, field().value.length);
  const local = clipboard();
  expect(await dispatch('copy', local)).toBe(true);
  field().setSelectionRange(field().value.length, field().value.length);
  const read = vi.spyOn(clipboardApi, 'readClipboardText').mockResolvedValueOnce(token);
  expect(await pressPlain()).toBe(true);
  expect(read).toHaveBeenCalledOnce();
  expect(field().value).toBe('Compare ' + token.repeat(2));
  await click('.composer-attachment-remove');
  expect(field().value).toBe('Compare ' + token);
  expect(send()).toEqual([]);
});

it.each(['pending-owner', 'selection', 'edit-undo', 'blur', 'composition', 'popup'])(
  'abandons a pending plain paste after %s', async (reason) => {
    await mount(false, false, true);
    await edit('before MARK after');
    field().setSelectionRange(7, 11);
    let finish!: (text: string) => void;
    const read = vi.spyOn(clipboardApi, 'readClipboardText').mockImplementationOnce(
      () => new Promise<string>(resolve => { finish = resolve; }),
    );
    expect(await pressPlain()).toBe(true);
    expect(read).toHaveBeenCalledOnce();
    const current = read.mock.calls[0][0]!;
    expect(current()).toBe(true);
    if (reason === 'pending-owner') {
      await click('.session-row[data-session-id="' + SESSION_ID_2 + '"]');
      expect(get('.session-row.is-active')?.dataset.sessionId).toBe(SESSION_ID_2);
      await edit('before MARK after');
      field().setSelectionRange(7, 11);
    } else if (reason === 'selection') field().setSelectionRange(2, 3);
    else if (reason === 'edit-undo') {
      await edit('edited'); await edit('before MARK after');
      field().setSelectionRange(7, 11);
    } else if (reason === 'blur') {
      await act(async () => { field().blur(); field().focus(); });
    } else if (reason === 'composition') {
      await act(async () => { field().dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true })); });
    } else {
      const dialog = document.createElement('div');
      dialog.setAttribute('aria-modal', 'true');
      host.append(dialog);
    }
    expect(current()).toBe(false);
    await act(async () => finish(large));
    expect(field().value).toBe('before MARK after');
    expect(card()).toBeNull();
    expect(send()).toEqual([]);
    expect(JSON.stringify(localStorage)).not.toContain('actual clipboard body');
  },
);

it('does not read on repeats or IME, or fall back to media on oversize, denied and empty plain reads', async () => {
  await mount();
  await edit('before MARK after');
  field().setSelectionRange(7, 11, 'backward');
  const read = vi.spyOn(clipboardApi, 'readClipboardText').mockResolvedValueOnce('é'.repeat(262145))
    .mockResolvedValueOnce(null).mockResolvedValueOnce('');
  for (const flags of [{ repeat: true }, { isComposing: true }, { keyCode: 229 }]) {
    expect(await pressPlain(flags)).toBe(true);
  }
  expect(read).not.toHaveBeenCalled();
  const commands = vi.fn();
  const prior = document.execCommand;
  document.execCommand = commands;
  try {
    for (let i = 1; i <= 3; i++) {
      expect(await pressPlain()).toBe(true);
      expect(read).toHaveBeenCalledTimes(i);
      expect(field().value).toBe('before MARK after');
      expect([field().selectionStart, field().selectionEnd, field().selectionDirection]).toEqual([7, 11, 'backward']);
    }
    expect(commands).not.toHaveBeenCalled();
  } finally {
    document.execCommand = prior;
  }
  expect(card()).toBeNull();
  expect(send()).toEqual([]);
});

it('respects an explicit global shortcut without removing the menu action', async () => {
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ keymapOverrides: { commandPalette: ['Mod+Shift+V'] } }));
  await mount();
  await edit('draft');
  const read = vi.spyOn(clipboardApi, 'readClipboardText').mockResolvedValue('must not apply');
  await key('F10', { shiftKey: true });
  expect(plainItem().textContent).toBe('Paste as plain text');
  expect(plainItem().disabled).toBe(false);
  await act(async () => { plainItem().dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true })); });
  await pressPlain();
  expect(read).not.toHaveBeenCalled();
  expect(field().value).toBe('draft');
});

it.each(['current', 'edit-undo', 'switch-chat'])(
  'delivers a delayed Paste to exactly the reviewed composer (%s)', async (action) => {
    await mount(false, false, true);
    const text = 'keep this draft';
    await edit(text);
    field().setSelectionRange(5, 9);
    let done!: (text: string) => void;
    const read = vi.spyOn(clipboardApi, 'readClipboardText').mockImplementationOnce(
      () => new Promise<string>((resolve) => { done = resolve; }),
    );
    await key('F10', { shiftKey: true });
    expect(read).not.toHaveBeenCalled();
    const item = document.querySelector<HTMLButtonElement>('[data-context-menu="context-menu-edit"] [data-menu-item="paste"]');
    expect(item).not.toBeNull();
    await act(async () => { item!.click(); });
    expect(read).toHaveBeenCalledExactlyOnceWith(expect.any(Function));
    const current = read.mock.calls[0][0]!;
    expect(current()).toBe(true);
    if (action === 'switch-chat') {
      await click('.session-row[data-session-id="' + SESSION_ID_2 + '"]');
      expect(get('.session-row.is-active')?.dataset.sessionId).toBe(SESSION_ID_2);
      await edit(text);
      field().setSelectionRange(5, 9);
    }
    if (action === 'edit-undo') {
      await edit('a temporary edit');
      await edit(text);
      field().setSelectionRange(5, 9);
    }
    expect(current()).toBe(action === 'current');
    await act(async () => done(large));
    expect(read).toHaveBeenCalledOnce();
    expect(field().value).toBe(text);
    expect(Boolean(card())).toBe(action === 'current');
    expect(host.textContent).not.toContain('actual clipboard body');
    expect(JSON.stringify(localStorage)).not.toContain('actual clipboard body');
    expect(loadQueueStore()).toEqual({});
    expect(send()).toEqual([]);
  },
);

it.each(['send', 'steer', 'queue'])('keeps a native large edit and exact %s text while compact', async (mode) => {
  await mount(mode !== 'send');
  await edit('left ✂️ right');
  field().setSelectionRange(5, 7);
  expect(await dispatch('paste', clipboard(medium))).toBe(false);
  const expected = 'left ' + medium + ' right';
  expect(draft()).toBe(expected);
  expect(field().value).toBe(expected);
  expect(field().dataset.compact).toBe('true');
  expect(card()).toBeNull();
  expect(send()).toHaveLength(0);
  await key('Enter', { altKey: mode === 'queue' });
  if (mode === 'queue') {
    expect(queueForSession(loadQueueStore(), SESSION_ID)[0]?.text).toBe(expected);
    expect(send()).toHaveLength(0);
  } else {
    expect(send()).toHaveLength(1);
    expect(send()[0][0]).toBe(mode + '_prompt');
    expect(send()[0][1].prompt).toBe(expected);
  }
});

it('restores a compact draft, expands and copies every character without moving the selection', async () => {
  const copy = vi.fn().mockResolvedValue(undefined);
  vi.stubGlobal('navigator', { clipboard: { writeText: copy }, userAgent: 'Windows', platform: 'Win32' });
  saveDrafts({ [draftStorageKey(SESSION_ID)]: medium });
  await mount();
  const toggle = '.composer-text-tools button[aria-expanded]';
  expect(field().value).toBe(medium);
  expect(get(toggle).getAttribute('aria-controls')).toBe(field().id);
  expect(get(toggle).getAttribute('aria-expanded')).toBe('false');
  field().setSelectionRange(5, 19, 'backward');
  await click(toggle);
  expect(get(toggle).getAttribute('aria-expanded')).toBe('true');
  expect(document.activeElement).toBe(field());
  await click('.composer-text-tools [aria-label="Copy full text"]');
  expect(copy).toHaveBeenCalledWith(medium);
  await click(toggle);
  expect([field().selectionStart, field().selectionEnd, field().selectionDirection]).toEqual([5, 19, 'backward']);
  expect(field().value).toBe(medium);
  expect(send()).toHaveLength(0);
});

it.each(['selection', 'owner', 'edit', 'new copy'] as const)(
  'retires the earlier full draft copy after a change to %s', async (change) => {
    saveDrafts({ [draftStorageKey(SESSION_ID)]: medium, [draftStorageKey(SESSION_ID_2)]: medium });
    await mount(false, false, true);
    const control = '.composer-text-tools [title="Copy full text"]';
    let finish!: (ok: boolean) => void;
    const copy = vi.spyOn(clipboardApi, 'copyToClipboard')
      .mockImplementationOnce(() => new Promise<boolean>(resolve => { finish = resolve; }))
      .mockResolvedValue(true);
    try {
      field().focus();
      field().setSelectionRange(5, 19, 'backward');
      await click(control);
      expect(copy).toHaveBeenCalledExactlyOnceWith(medium, expect.any(Function), field(), { exact: true });
      const current = copy.mock.calls[0]![1]!;
      expect(current()).toBe(true);
      if (change === 'selection') field().setSelectionRange(5, 19, 'forward');
      if (change === 'edit') {
        await edit('different');
        await edit(medium);
      }
      if (change === 'owner') {
        await click('.session-row[data-session-id="' + SESSION_ID_2 + '"]');
        expect(get('.session-row.is-active')?.dataset.sessionId).toBe(SESSION_ID_2);
      }
      if (change === 'new copy') await click(control);
      expect(current()).toBe(false);
      const focus = document.activeElement;
      await act(async () => finish(change !== 'new copy'));
      expect(document.activeElement).toBe(focus);
      expect(get(control).getAttribute('aria-label')).toBe(change === 'new copy' ? 'Copied' : 'Copy full text');
      expect(field().value).toBe(medium);
      if (change === 'selection') expect(field().selectionDirection).toBe('forward');
      expect(send()).toEqual([]);
    } finally { copy.mockRestore(); }
  },
);

it('retains original CRLF bytes for a pasted attachment and refuses a normalized fallback', async () => {
  const write = vi.fn().mockRejectedValueOnce(new Error()).mockResolvedValue(undefined);
  vi.stubGlobal('navigator', { clipboard: { writeText: write }, userAgent: 'Windows', platform: 'Win32' });
  await mount();
  await edit('keep this draft');
  expect(await dispatch('paste', clipboard(large))).toBe(true);
  await click('.composer-context-button');
  const control = '.composer-text-tools [title="Copy full text"]';
  const command = Object.getOwnPropertyDescriptor(document, 'execCommand');
  const local = vi.fn(() => true);
  Object.defineProperty(document, 'execCommand', { configurable: true, value: local });
  try {
    const preview = get('.composer-context-preview pre');
    preview.blur();
    expect(document.activeElement).toBe(document.body);
    await click(control);
    expect(document.activeElement).toBe(preview);
    expect(write).toHaveBeenCalledExactlyOnceWith(large);
    expect(local).not.toHaveBeenCalled();
    expect(get(control).getAttribute('aria-label')).toBe('Copy failed');
    await click(control);
    expect(write).toHaveBeenLastCalledWith(large);
    expect(get(control).getAttribute('aria-label')).toBe('Copied');
    expect(field().value).toBe('keep this draft');
    expect(send()).toHaveLength(0);
  } finally {
    if (command) Object.defineProperty(document, 'execCommand', command);
    else Reflect.deleteProperty(document, 'execCommand');
  }
});

it('reveals a compact preview and its returning trigger without scrolling the draft', async () => {
  await mount();
  await edit('keep this draft');
  field().setSelectionRange(5, 9, 'backward');
  expect(await dispatch('paste', clipboard(large))).toBe(true);
  const list = get('.composer-staged');
  const button = get('.composer-context-button');
  const outer = get('.workbench-viewport');
  Object.defineProperties(list, {
    clientHeight: { value: 40 }, scrollHeight: { value: 220 }, currentCSSZoom: { value: 1.2 },
  });
  const bounds = Element.prototype.getBoundingClientRect;
  vi.spyOn(Element.prototype, 'getBoundingClientRect').mockImplementation(function (this: Element) {
    if (this === list) return new DOMRect(0, 80, 320, 48);
    if (this === button) return new DOMRect(0, 80 - list.scrollTop * 1.2, 120, 24);
    if (this.matches('.composer-context-preview pre')) {
      return new DOMRect(0, 200 - list.scrollTop * 1.2, 300, 24);
    }
    return bounds.call(this);
  });
  outer.scrollTop = 14;
  field().scrollTop = 23;
  await click('.composer-context-button');
  const preview = get('.composer-context-preview pre');
  expect(document.activeElement).toBe(preview);
  expect(list.scrollTop).toBeCloseTo(80);
  await act(async () => {
    preview.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
  });
  expect(document.activeElement).toBe(button);
  expect(list.scrollTop).toBeCloseTo(0);
  expect(outer.scrollTop).toBe(14);
  expect(field().scrollTop).toBe(23);
  expect(field().value).toBe('keep this draft');
  expect([field().selectionStart, field().selectionEnd, field().selectionDirection]).toEqual([5, 9, 'backward']);
  expect(send()).toEqual([]);
});

it('fits completions to a zoomed chat and scrolls only their list on keyboard navigation', async () => {
  await mount();
  const wrap = get('.composer-wrap');
  const viewport = wrap.closest('.new-thread-stage, .workbench-viewport, .content-viewport')!;
  Object.defineProperty(wrap, 'currentCSSZoom', { value: 1.2 });
  const size = vi.spyOn(wrap, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 158, 360, 112));
  vi.spyOn(viewport, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 50, 400, 240));
  await edit('/');
  const popup = get('.composer-popup');
  expect(popup.style.maxHeight).toBe('80px');
  Object.defineProperties(popup, {
    clientHeight: { value: 80 }, scrollHeight: { value: 420 }, currentCSSZoom: { value: 1.2 },
  });
  vi.spyOn(popup, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 54, 360, 96));
  const choices = popup.querySelectorAll<HTMLElement>('[role="option"]');
  const last = choices[choices.length - 1]!;
  vi.spyOn(last, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 522, 360, 36));
  await key('ArrowUp');
  expect(last.getAttribute('aria-selected')).toBe('true');
  expect(field().getAttribute('aria-activedescendant')).toBe(last.id);
  expect(popup.scrollTop).toBeCloseTo(340);
  vi.spyOn(choices[0]!, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, -354, 360, 36));
  await key('ArrowDown');
  expect(popup.scrollTop).toBeCloseTo(0);
  size.mockReturnValue(new DOMRect(0, 122, 360, 112));
  await act(async () => { window.dispatchEvent(new Event('resize')); });
  expect(popup.style.maxHeight).toBe('50px');
  expect(viewport.scrollTop).toBe(0);
  await key('Escape');
  expect(get('.composer-popup')).toBeNull();
  expect(document.activeElement).toBe(field());
  expect(field().value).toBe('/');
  expect(send()).toEqual([]);
});

it.each([[0, 0], [5, 9], [12, 12]])('reviews and reverses oversized paste at [%i,%i]', async (start, end) => {
  await mount();
  const value = 'left KEEP 🪴';
  await edit(value);
  field().setSelectionRange(start, end, 'backward');
  expect(await dispatch('paste', clipboard(large))).toBe(true);
  expect(card().textContent).toContain('Pasted text');
  expect(field().value).toBe(value);
  expect([field().selectionStart, field().selectionEnd]).toEqual([start, end]);
  expect(JSON.stringify(localStorage)).not.toContain('actual clipboard body');
  await click('.composer-context-button');
  expect(get('.composer-context-preview pre').textContent).toBe(large.slice(0, 16384));
  await click('.composer-context-preview .composer-text-tools button:last-child');
  expect(card()).toBeNull();
  expect(field().value).toBe(value.slice(0, start) + large.replaceAll('\r\n', '\n') + value.slice(end));
  expect(get('.composer-text-tools').textContent).toContain('won’t be saved');
  expect(draft()).toBe(value);
  await key('z', { ctrlKey: true });
  expect(card()).not.toBeNull();
  expect(field().value).toBe(value);
  expect([field().selectionStart, field().selectionEnd]).toEqual([start, end]);
  await key('z', { ctrlKey: true });
  expect(card()).toBeNull();
  await key('y', { ctrlKey: true });
  expect(card()).not.toBeNull();
  await key('Enter');
  expect(send()).toHaveLength(1);
  expect(send()[0][1].prompt).toBe(value);
  expect(send()[0][1].attachments).toEqual([{ name: 'pasted-text-1.txt', media_type: 'text/plain', data: large }]);
  expect(JSON.stringify(localStorage)).not.toContain('actual clipboard body');
});

it('restores an exact staged paste and its inline controls after rejection without exposing the body', async () => {
  await mount(false, true);
  await edit('Please check');
  await dispatch('paste', clipboard(large));
  await key('Enter');
  expect(send()).toHaveLength(1);
  expect(field().value).toBe('Please check');
  expect(card().textContent).toContain('Pasted text');
  expect(host.textContent).not.toContain('untrusted native rejection');
  expect(host.textContent).not.toContain('actual clipboard body');
  expect(JSON.stringify(localStorage)).not.toContain('actual clipboard body');
  await click('.composer-context-button');
  expect(get('.composer-context-preview .composer-text-tools').textContent).toContain('Insert inline');
  expect(get('.composer-context-preview pre').textContent).toBe(large.slice(0, 16384));
});

it('uses the context-menu route for massive text and keeps the entire draft on a blocked steer or queue', async () => {
  await mount(true);
  await edit('ask');
  await act(async () => {
    expect(await pasteIntoField(field(), { start: 1, end: 2 }, large)).toBe('ok');
  });
  expect(card()).not.toBeNull();
  await key('Enter');
  await key('Enter', { altKey: true });
  expect(field().value).toBe('ask');
  expect(card()).not.toBeNull();
  expect(send()).toHaveLength(0);
  expect(loadQueueStore()).toEqual({});
});

it('refuses excessive, unsafe or private text as an attachment without clearing or sending the selection', async () => {
  await mount();
  await edit('kept');
  field().setSelectionRange(0, 4);
  for (const data of ['x'.repeat(1048577), '/secret KEY ' + large, large + '\u0002']) {
    expect(await dispatch('paste', clipboard(data))).toBe(true);
    expect(field().value).toBe('kept');
    expect(field().selectionEnd).toBe(4);
    expect(draft()).toBe('kept');
    expect(card()).toBeNull();
  }
  expect(send()).toHaveLength(0);
});

it('restores exact local links while identical clipboard text and re-added files stay unlinked', async () => {
  await mount();
  await edit('Compare ');
  await dispatch('paste', clipboard(large));
  await click('.composer-attachment-name');
  const token = '@pasted-text-1.txt ';
  expect(field().value).toBe('Compare ' + token);
  await click('.composer-context-button');
  expect(get('.composer-context-preview .composer-text-tools').textContent).toContain('Remove its @ mentions');
  expect(get('.composer-context-preview .composer-text-tools button:last-child').hasAttribute('disabled')).toBe(true);
  await click('.composer-context-button');
  field().setSelectionRange(8, field().value.length);
  const local = clipboard();
  expect(await dispatch('copy', local)).toBe(true);
  expect(local.getData('text/plain')).toBe(token);
  field().setSelectionRange(field().value.length, field().value.length);
  expect(await dispatch('paste', local)).toBe(true);
  expect(await dispatch('paste', clipboard(token))).toBe(false);
  expect(field().value).toBe('Compare ' + token.repeat(3));
  await click('.composer-attachment-remove');
  expect(field().value).toBe('Compare ' + token);
  await dispatch('paste', clipboard(large));
  expect(await dispatch('paste', local)).toBe(false);
  await click('.composer-attachment-remove');
  expect(field().value).toBe('Compare ' + token.repeat(2));
});

it('retains the same copied link on a cut and paste within this live composer', async () => {
  await mount();
  await edit('Compare ');
  await dispatch('paste', clipboard(large));
  await click('.composer-attachment-name');
  field().setSelectionRange(8, field().value.length);
  const cut = clipboard();
  expect(await dispatch('cut', cut)).toBe(true);
  expect(cut.getData('text/plain')).toBe('@pasted-text-1.txt ');
  expect(field().value).toBe('Compare ');
  expect(await dispatch('paste', cut)).toBe(true);
  await click('.composer-attachment-remove');
  expect(field().value).toBe('Compare ');
  expect(send()).toHaveLength(0);
});

function explicitFile(name: string, body: string, type = 'text/plain') {
  const file = new File([body], name, { type });
  const read = vi.fn(async () => new TextEncoder().encode(body).buffer);
  Object.defineProperty(file, 'arrayBuffer', { value: read });
  return { file, read };
}

it('stages explicit Markdown and source bytes in order without pasting file paths, replacing a range or sending', async () => {
  await mount();
  await edit('Treat this as context');
  field().setSelectionRange(6, 10, 'backward');
  const md = explicitFile('readme.md', 'Sensitive note 🪴\r\n', 'text/markdown');
  const ts = explicitFile('a.ts', 'export const count = 2;', 'video/mp2t');
  const data = clipboard('file:///private/readme.md');
  Object.assign(data, { files: [md.file, ts.file], types: ['Files', 'text/plain', 'text/uri-list'] });
  const read = vi.spyOn(data, 'getData');
  expect(await dispatch('paste', data)).toBe(true);
  expect(read).not.toHaveBeenCalled();
  expect(md.read).toHaveBeenCalledTimes(1);
  expect(ts.read).toHaveBeenCalledTimes(1);
  expect(field().value).toBe('Treat this as context');
  expect([field().selectionStart, field().selectionEnd, field().selectionDirection]).toEqual([6, 10, 'backward']);
  expect(host.querySelectorAll('[data-testid="composer-local-context"]')).toHaveLength(2);
  expect(send()).toEqual([]);
  expect(JSON.stringify(localStorage)).not.toContain('Sensitive note');
  expect(JSON.stringify(localStorage)).not.toContain('file:///');
  await key('Enter');
  expect(send()[0][1].attachments).toEqual([
    { name: 'readme.md', media_type: 'text/plain', data: 'Sensitive note 🪴\r\n' },
    { name: 'a.ts', media_type: 'text/plain', data: 'export const count = 2;' },
  ]);
});

it('refuses oversized and unsafe clipboard files while preserving safe neighbors and the busy draft', async () => {
  await mount(true);
  await edit('Keep me');
  const big = explicitFile('oversized.md', 'x'.repeat(MAX_CONTEXT_BYTES + 1));
  const broken = explicitFile('bad.txt', 'data\u0000');
  const small = explicitFile('one.txt', 'safe bytes');
  const data = clipboard('alternate text');
  Object.assign(data, { files: [big.file, broken.file, small.file] });
  expect(await dispatch('paste', data)).toBe(true);
  expect(big.read).not.toHaveBeenCalled();
  expect(broken.read).toHaveBeenCalledTimes(1);
  expect(small.read).toHaveBeenCalledTimes(1);
  expect(card().textContent).toContain('one.txt');
  expect(host.querySelectorAll('.composer-attachment')).toHaveLength(1);
  await key('Enter', { altKey: true });
  expect(loadQueueStore()).toEqual({});
  expect(send()).toEqual([]);
  expect(field().value).toBe('Keep me');
});

it('leaves a noncancelable file paste to its original recipient', async () => {
  await mount();
  await edit('keep');
  const { file, read } = explicitFile('note.md', 'not claimed');
  const event = new Event('paste', { bubbles: true, cancelable: false });
  Object.defineProperty(event, 'clipboardData', { value: { files: [file] } });
  await act(async () => { field().dispatchEvent(event); });
  expect(read).not.toHaveBeenCalled();
  expect(card()).toBeNull();
  expect(field().value).toBe('keep');
});

it('checks the shared attachment count before reading a clipboard file', async () => {
  await mount();
  await edit('keep');
  const entries = Array.from({ length: MAX_ATTACHMENT_COUNT + 1 }, (_, i) => explicitFile(i + '.txt', 'a'));
  const data = clipboard();
  Object.assign(data, { files: entries.map(entry => entry.file) });
  expect(await dispatch('paste', data)).toBe(true);
  expect(host.querySelectorAll('.composer-attachment')).toHaveLength(MAX_ATTACHMENT_COUNT);
  expect(entries.at(-1)!.read).not.toHaveBeenCalled();
  expect(await dispatch('paste', data)).toBe(true);
  expect(entries[0]!.read).toHaveBeenCalledTimes(1);
  expect(field().value).toBe('keep');
  expect(send()).toEqual([]);
});

it.each(['/secret', '/btw check', '/goal'])('does not import clipboard files into a %s action', async value => {
  await mount();
  await edit(value);
  const { file, read } = explicitFile('private.txt', 'private payload');
  const data = clipboard('private fallback');
  Object.assign(data, { files: [file] });
  expect(await dispatch('paste', data)).toBe(true);
  expect(read).not.toHaveBeenCalled();
  expect(field().value).toBe(value);
  expect(card()).toBeNull();
  expect(send()).toEqual([]);
});

it('uses original Office text without reading its RTF or image rendition', async () => {
  await mount();
  const data = clipboard(large);
  Object.assign(data, { files: [new File(['preview'], 'preview.png', { type: 'image/png' })],
    types: ['Files', 'application/rtf', 'text/plain'] });
  const read = vi.spyOn(data, 'getData');
  expect(await dispatch('paste', data)).toBe(true);
  expect(read.mock.calls).toEqual([['text/plain']]);
  expect(card().textContent).toContain('Pasted text');
  expect(get('[data-kind="image"]')).toBeNull();
  await key('Enter');
  expect(send()[0][1].attachments).toEqual([{ name: 'pasted-text-1.txt', media_type: 'text/plain', data: large }]);
});

const historyItem = (id: 'undo' | 'redo') =>
  document.querySelector<HTMLButtonElement>('#edit-context-menu [data-menu-item="' + id + '"]')!;
async function openHistory() {
  await act(async () => field().focus());
  await key('F10', { shiftKey: true });
}
async function replay(id: 'undo' | 'redo') {
  expect(historyItem(id).disabled).toBe(false);
  await act(async () => historyItem(id).click());
}

it.each(['card', 'inline'])('replays one %s edit from the composer menu without touching the clipboard', async kind => {
  await mount();
  const original = 'left KEEP 🥬';
  await edit(original);
  field().setSelectionRange(5, 9, 'backward');
  const read = vi.spyOn(clipboardApi, 'readClipboardText').mockResolvedValue(large);
  await openHistory();
  expect(historyItem('undo').disabled).toBe(true);
  expect(historyItem('redo').disabled).toBe(true);
  if (kind === 'inline') await act(async () => plainItem().click());
  else {
    await act(async () => document.activeElement?.dispatchEvent(
      new KeyboardEvent('keydown', { key: 'Escape', bubbles: true })));
    expect(await dispatch('paste', clipboard(large))).toBe(true);
  }
  const result = kind === 'inline' ? 'left ' + large.replaceAll('\r\n', '\n') + ' 🥬' : original;
  expect(field().value).toBe(result);
  expect(Boolean(card())).toBe(kind === 'card');
  await openHistory();
  expect(historyItem('redo').disabled).toBe(true);
  await replay('undo');
  expect(field().value).toBe(original);
  expect(card()).toBeNull();
  expect(document.activeElement).toBe(field());
  expect([field().selectionStart, field().selectionEnd, field().selectionDirection]).toEqual([5, 9, 'backward']);
  await openHistory();
  expect(historyItem('undo').disabled).toBe(true);
  await replay('redo');
  expect(field().value).toBe(result);
  expect(Boolean(card())).toBe(kind === 'card');
  expect(document.activeElement).toBe(field());
  expect(read).toHaveBeenCalledTimes(kind === 'inline' ? 1 : 0);
  expect(send()).toEqual([]);
  expect(loadQueueStore()).toEqual({});
});

it.each(['selection', 'identical', 'readonly', 'focus', 'composing', 'dialog'])(
  'leaves history alone after the original menu loses its %s precondition', async change => {
    await mount();
    await edit('keep draft');
    expect(await dispatch('paste', clipboard(large))).toBe(true);
    await openHistory();
    const target = field();
    if (change === 'selection') target.setSelectionRange(0, 2);
    if (change === 'identical') await act(async () => target.dispatchEvent(new Event('input', { bubbles: true })));
    if (change === 'readonly') { target.readOnly = true; target.readOnly = false; }
    if (change === 'focus') {
      const other = document.createElement('input');
      host.appendChild(other);
      target.addEventListener('focus', () => other.focus(), { once: true });
    }
    if (change === 'composing') await act(async () =>
      target.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true })));
    if (change === 'dialog') {
      const dialog = document.createElement('div');
      dialog.setAttribute('aria-modal', 'true');
      host.appendChild(dialog);
    }
    await replay('undo');
    expect(target.value).toBe('keep draft');
    expect(card()).not.toBeNull();
    expect(send()).toEqual([]);
  },
);

it('keeps an ordinary menu paste separate from typing the original draft', async () => {
  await mount();
  await edit('before MARK after');
  field().setSelectionRange(7, 11, 'backward');
  const read = vi.spyOn(clipboardApi, 'readClipboardText').mockResolvedValue('replacement');
  await openHistory();
  await act(async () => document.querySelector<HTMLButtonElement>(
    '#edit-context-menu [data-menu-item="paste"]')!.click());
  expect(field().value).toBe('before replacement after');
  await openHistory();
  await replay('undo');
  expect(field().value).toBe('before MARK after');
  expect([field().selectionStart, field().selectionEnd, field().selectionDirection]).toEqual([7, 11, 'backward']);
  await key('y', { ctrlKey: true });
  expect(field().value).toBe('before replacement after');
  expect(read).toHaveBeenCalledOnce();
  expect(send()).toEqual([]);
});


it('leaves ambiguous plain selections to native paste and stages a verified clipboard file item once', async () => {
  await mount();
  await edit('Do not replace');
  const note = explicitFile('notes.md', 'Reviewed document', 'text/markdown');
  const data = clipboard('alternate text');
  Object.assign(data, { files: [note.file], types: ['Files', 'text/plain'] });
  const getData = vi.spyOn(data, 'getData');
  // Observe the app before the default action. dispatch() also simulates
  // the browser reading text/plain and editing the field after this event.
  const native = new Event('paste', { bubbles: true, cancelable: true });
  Object.defineProperty(native, 'clipboardData', { value: data });
  await act(async () => { field().dispatchEvent(native); });
  expect(native.defaultPrevented).toBe(false);
  expect(getData).not.toHaveBeenCalled();
  expect(note.read).not.toHaveBeenCalled();
  expect(host.querySelectorAll('.composer-attachment')).toHaveLength(0);
  Object.assign(data, { items: [{ kind: 'file', getAsFile: () => note.file }] });
  expect(await dispatch('paste', data)).toBe(true);
  expect(getData).not.toHaveBeenCalled();
  expect(note.read).toHaveBeenCalledTimes(1);
  expect(host.querySelectorAll('[data-testid="composer-local-context"]')).toHaveLength(1);
  expect(field().value).toBe('Do not replace');
  expect(send()).toEqual([]);
});

it('preserves native plain text exactly once when a clipboard file is only a rendition', async () => {
  await mount();
  await edit('Start');
  const note = explicitFile('notes.md', 'not the plain text', 'text/markdown');
  const data = clipboard(' here');
  Object.assign(data, { files: [note.file], types: ['Files', 'text/plain'] });
  expect(await dispatch('paste', data)).toBe(false);
  expect(field().value).toBe('Start here');
  expect(note.read).not.toHaveBeenCalled();
  expect(host.querySelectorAll('.composer-attachment')).toHaveLength(0);
  expect(send()).toEqual([]);
});
