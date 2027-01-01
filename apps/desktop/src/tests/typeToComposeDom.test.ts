// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { AgentEvent } from '../contract';
import { setFieldValue } from '../lib/fieldEdit';
import { draftStorageKey, loadDrafts } from '../lib/drafts';
import { PREFS_STORAGE_KEY } from '../lib/preferences';
import { session, snapshot, userMessage, SESSION_ID, SESSION_ID_2 } from './fixtures';

const bridge = vi.hoisted(() => ({
  invoke: vi.fn(),
  event: null as null | ((args: { payload: AgentEvent }) => void),
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: bridge.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, receive: typeof bridge.event) => {
    if (name === 'agent-event') bridge.event = receive;
    return () => {};
  },
}));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root;
let container: HTMLElement;
const originalScroll = Element.prototype.scrollIntoView;
const get = (selector: string) => container.querySelector<HTMLElement>(selector)!;
const input = () => get('.composer-input') as HTMLTextAreaElement;
const blur = () => (document.activeElement as HTMLElement)?.blur();
const focusBody = () => act(async () => blur());
const file = () => new File(['%PDF-1.4\n%%EOF'], 'sample.pdf', { type: 'application/pdf' });

beforeEach(() => {
  localStorage.clear();
  vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  vi.stubGlobal('matchMedia', () => ({
    matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn(),
  }));
  Element.prototype.scrollIntoView = vi.fn();
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
  bridge.event = null;
});

async function mount(transcript = false) {
  const other = session({ id: SESSION_ID_2, title: 'Other chat' });
  const displayed = snapshot({ sessions: [session(), other],
    messages: transcript ? [userMessage('question', 'Read me', 1)] : [] });
  bridge.invoke.mockReset().mockImplementation(async (name: string) => {
    switch (name) {
      case 'bootstrap': return displayed;
      case 'load_session': return { ...displayed, session: other, messages: [] };
      case 'get_home_overview': return { workspace_path: displayed.workspace_path, projects: [], sessions: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_empty_sessions':
      case 'list_projects':
      case 'pending_questions':
      case 'pending_secret_requests': return [];
      default: throw new Error('Unexpected host request');
    }
  });
  await act(async () => root.render(createElement(App)));
  await focusBody();
}

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  document.getSelection()?.removeAllRanges();
  Element.prototype.scrollIntoView = originalScroll;
  localStorage.clear();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  expect(bridge.invoke.mock.calls.some(([name]) =>
    ['send_prompt', 'steer_prompt', 'reply_permission', 'terminal_write', 'cancel_turn'].includes(name))).toBe(false);
});

async function key(value: string, options: KeyboardEventInit = {}, target: EventTarget = document.body) {
  const event = new KeyboardEvent('keydown', { key: value, bubbles: true, cancelable: true, ...options });
  await act(async () => { target.dispatchEvent(event); });
  return event.defaultPrevented;
}

async function paste(value: string, target: EventTarget = document.body, files: File[] = []) {
  const event = new Event('paste', { bubbles: true, cancelable: true });
  const read = vi.fn(() => value);
  Object.defineProperty(event, 'clipboardData', { value: { files, getData: read } });
  await act(async () => { target.dispatchEvent(event); });
  return { read, handled: event.defaultPrevented };
}

const permission = () => bridge.event?.({ payload: { type: 'permission_requested', request: {
  id: 'guard', action: 'read', target: 'workspace.txt', session_id: SESSION_ID,
} } });

it('appends Unicode at the draft end, persists it and leaves subsequent input to the focused field', async () => {
  await mount();
  await act(async () => {
    input().focus();
    setFieldValue(input(), 'keep', 1);
    input().setSelectionRange(0, 2);
    blur();
  });
  expect(await key('🐈')).toBe(true);
  expect(document.activeElement).toBe(input());
  expect(input().value).toBe('keep🐈');
  expect(input().selectionStart).toBe(6);
  expect(loadDrafts()[draftStorageKey(SESSION_ID)]).toBe('keep🐈');
  expect(await key('X', { shiftKey: true }, input())).toBe(false);
  expect((await paste('native', input())).read).not.toHaveBeenCalled();
  expect(input().value).toBe('keep🐈');
});

it('takes only a real paste and uses plain text once, including literal shell and command prefixes', async () => {
  await mount();
  await key('v', { ctrlKey: true });
  await key('v', { metaKey: true });
  await key('Insert', { shiftKey: true });
  expect(input().value).toBe('');
  const result = await paste('! hello\r\n/run');
  expect(result.handled).toBe(true);
  expect(result.read).toHaveBeenCalledExactlyOnceWith('text/plain');
  expect(input().value).toBe('! hello\n/run');
  await focusBody();
  expect(await key('Z', { shiftKey: true })).toBe(true);
  expect(input().value).toBe('! hello\n/runZ');
  expect(bridge.invoke.mock.calls.some(([name]) => name === 'load_session')).toBe(false);
});

it('does not turn stray punctuation into a shell command, navigation or submission', async () => {
  await mount();
  expect(await key('!', { shiftKey: true })).toBe(true);
  expect(input().value).toBe('!');
  await focusBody();
  expect(await key('Enter')).toBe(false);
  expect(bridge.invoke.mock.calls.some(([name]) => name === 'load_session')).toBe(false);
  expect(input().value).toBe('!');
});

it('requires a pointer click on the transcript and protects reading, text selection and focus changes', async () => {
  await mount(true);
  const scroller = get('.workbench-scroll');
  const line = get('.turn-bubble-text');
  await act(async () => scroller.focus());
  expect(await key('n', {}, scroller)).toBe(false);
  await act(async () => {
    line.dispatchEvent(new MouseEvent('click', { bubbles: true, detail: 1 }));
    document.getSelection()!.selectAllChildren(line);
  });
  expect(await key('x', {}, scroller)).toBe(false);
  expect((await paste('do not read', scroller)).read).not.toHaveBeenCalled();
  document.getSelection()?.removeAllRanges();
  expect(await key(' ', {}, scroller)).toBe(false);
  expect(await key('é', {}, scroller)).toBe(true);
  expect(input().value).toBe('é');
  await act(async () => scroller.focus());
  expect(await key('2', {}, scroller)).toBe(false);
});

it('keeps composition, modifiers, held keys, cancelled input, navigation and hidden-window events native', async () => {
  await mount();
  for (const value of [' ', '\n', '\t', '\u0000', '\u200b', 'PageDown', 'Dead', 'Process', 'F12', 'ab']) {
    expect(await key(value)).toBe(false);
  }
  for (const opts of [{ altKey: true }, { ctrlKey: true, altKey: true }, { repeat: true },
    { isComposing: true }, { keyCode: 229 }, { modifierAltGraph: true }]) {
    expect(await key('λ', opts)).toBe(false);
  }
  document.body.addEventListener('keydown', (event) => event.preventDefault(), { once: true });
  await key('r');
  document.body.addEventListener('paste', (event) => event.preventDefault(), { once: true });
  expect((await paste('cancelled')).read).not.toHaveBeenCalled();
  document.body.dispatchEvent(new Event('compositionstart', { bubbles: true }));
  expect(await key('w')).toBe(false);
  expect((await paste('IME')).read).not.toHaveBeenCalled();
  document.body.dispatchEvent(new Event('compositionend', { bubbles: true }));
  window.dispatchEvent(new Event('blur'));
  expect(await key('a')).toBe(false);
  expect((await paste('inactive')).read).not.toHaveBeenCalled();
  expect(input().value).toBe('');
});

it('does not inspect clipboard data from controls, forms, terminal input, editable fields or popovers', async () => {
  await mount();
  const area = document.createElement('div');
  area.innerHTML = '<form><input type="password"><button></button><textarea></textarea></form>' +
    '<div contenteditable="true" tabindex="0"></div><div class="terminal-panel" tabindex="0"></div>';
  container.append(area);
  for (const field of area.querySelectorAll<HTMLElement>('input,button,textarea,[tabindex]')) {
    field.focus();
    expect(await key('x', {}, field)).toBe(false);
    expect((await paste('protected', field)).read).not.toHaveBeenCalled();
    expect((await paste('retargeted')).read).not.toHaveBeenCalled();
  }
  await focusBody();
  for (const role of ['dialog', 'alertdialog', 'menu']) {
    area.setAttribute('role', role);
    expect(await key('x')).toBe(false);
    expect((await paste('protected')).read).not.toHaveBeenCalled();
  }
  expect(input().value).toBe('');
});

it.each(['terminal', 'browser'])('protects the active %s and its shortcut', async (panel) => {
  await mount();
  expect(await key(panel === 'browser' ? 'b' : 'j', { ctrlKey: true, altKey: panel === 'browser' })).toBe(true);
  await focusBody();
  expect(await key('x')).toBe(false);
  expect((await paste('terminal')).read).not.toHaveBeenCalled();
  expect(input().value).toBe('');
});

it('rechecks the current owner after focus and never writes through a pending permission', async () => {
  await mount();
  input().addEventListener('focus', permission, { once: true });
  await key('x');
  expect(get('[role=alertdialog] .permission-target')?.textContent).toBe('workspace.txt');
  await focusBody();
  // A held permission key and an unrelated printable key both stay out of chat.
  expect(await key('y', { repeat: true })).toBe(false);
  expect(await key('λ')).toBe(false);
  expect((await paste('protected')).read).not.toHaveBeenCalled();
  expect(input().value).toBe('');
});

function deferredReader() {
  let finish: (() => void) | undefined;
  vi.stubGlobal('FileReader', class {
    result = 'data:application/pdf;base64,' + btoa('%PDF-1.4\n%%EOF');
    onload?: () => void;
    readAsDataURL() { finish = () => this.onload?.(); }
  });
  return async () => {
    expect(finish).toBeTypeOf('function');
    await act(async () => finish?.());
  };
}

it('stages oversized transcript pastes once without exposing them to drafts or the prompt text', async () => {
  await mount(true);
  await focusBody();
  await key('X');
  await focusBody();
  const result = await paste('private clipboard body  \r\n'.repeat(3000));
  expect(result.handled).toBe(true);
  expect(result.read).toHaveBeenCalledTimes(1);
  expect(get('[data-testid="composer-local-context"]').textContent).toContain('Pasted text');
  expect(input().value).toBe('X');
  expect(loadDrafts()[draftStorageKey(SESSION_ID)]).toBe('X');
  expect(document.activeElement).toBe(input());
  expect(JSON.stringify(localStorage)).not.toContain('private clipboard body');
});

it('appends a large editable selection without invoking slow per-line execCommand insertion', async () => {
  await mount();
  const before = Object.getOwnPropertyDescriptor(document, 'execCommand');
  const slow = vi.fn(() => false);
  Object.defineProperty(document, 'execCommand', { configurable: true, value: slow });
  try {
    await focusBody();
    const raw = 'line\r\n'.repeat(3000);
    const normalized = 'line\n'.repeat(3000);
    expect((await paste(raw)).handled).toBe(true);
    expect(input().value).toBe(normalized);
    expect(loadDrafts()[draftStorageKey(SESSION_ID)]).toBe(normalized);
    expect(input().dataset.compact).toBe('true');
    expect(slow).not.toHaveBeenCalled();
    expect(await key('z', { ctrlKey: true }, input())).toBe(true);
    expect(input().value).toBe('');
    expect(await key('y', { ctrlKey: true }, input())).toBe(true);
    expect(input().value).toBe(normalized);
  } finally {
    if (before) Object.defineProperty(document, 'execCommand', before);
    else Reflect.deleteProperty(document, 'execCommand');
  }
});

it('routes explicit transcript file pastes through the same text-context reader without consuming a string', async () => {
  await mount();
  const file = new File(['draft'], 'example.md', { type: 'text/markdown' });
  const bytes = vi.fn(async () => new TextEncoder().encode('draft').buffer);
  Object.defineProperty(file, 'arrayBuffer', { value: bytes });
  const { read, handled } = await paste('file:///example.md', document.body, [file]);
  expect(handled).toBe(true);
  expect(read).not.toHaveBeenCalled();
  expect(bytes).toHaveBeenCalledTimes(1);
  expect(get('.composer-attachment').textContent).toContain('example.md');
  expect(input().value).toBe('');
});

it.each(['switch', 'permission'])('stops a mixed text-file paste interrupted by a %s before reading the next file',
  async change => {
    await mount(true);
    const first = new File(['one'], 'one.md', { type: 'text/markdown' });
    const second = new File(['two'], 'two.ts', { type: 'text/plain' });
    let finish!: () => void;
    Object.defineProperty(first, 'arrayBuffer', { value: () => new Promise(resolve => {
      finish = () => resolve(new TextEncoder().encode('one').buffer);
    }) });
    const next = vi.fn(async () => new TextEncoder().encode('two').buffer);
    Object.defineProperty(second, 'arrayBuffer', { value: next });
    expect((await paste('alternative', document.body, [first, second])).handled).toBe(true);
    if (change === 'switch') {
      await act(async () => get('.session-row[data-session-id="' + SESSION_ID_2 + '"]').click());
      expect(bridge.invoke).toHaveBeenCalledWith('load_session', { sessionId: SESSION_ID_2, target: { workspace: '/work/demo', created_at: session().created_at, parent_id: null } });
    } else {
      await act(async () => permission());
      expect(get('[role=alertdialog]')).not.toBeNull();
    }
    await act(async () => finish());
    expect(next).not.toHaveBeenCalled();
    expect(get('.composer-attachment')).toBeNull();
    expect(input().value).toBe('');
  });

it('pastes media exactly once via the existing attachment pipeline and preserves the draft', async () => {
  await mount();
  await key('m');
  await focusBody();
  const finish = deferredReader();
  const { read, handled } = await paste('text alternative', document.body, [file()]);
  expect(handled).toBe(true);
  expect(read).not.toHaveBeenCalled();
  await finish();
  expect(container.querySelectorAll('.composer-attachment')).toHaveLength(1);
  expect(input().value).toBe('m');
  await focusBody();
  await paste('invalid alternative', document.body, [new File([], 'invalid.pdf', { type: 'application/pdf' })]);
  expect(container.querySelectorAll('.composer-attachment')).toHaveLength(1);
  expect(document.body.textContent).toContain('PDF is empty.');
  expect(input().value).toBe('m');
});

it.each(['switch', 'permission'])('discards an attachment read overtaken by a %s', async (change) => {
  await mount(true);
  const finish = deferredReader();
  expect((await paste('alternative', document.body, [file()])).handled).toBe(true);
  if (change === 'switch') {
    await act(async () => get('.session-row[data-session-id="' + SESSION_ID_2 + '"]').click());
    expect(bridge.invoke).toHaveBeenCalledWith('load_session', { sessionId: SESSION_ID_2, target: { workspace: '/work/demo', created_at: session().created_at, parent_id: null } });
  } else {
    await act(async () => permission());
    expect(get('[role=alertdialog]')).not.toBeNull();
  }
  await finish();
  expect(get('.composer-attachment')).toBeNull();
  expect(input().value).toBe('');
});

const windowEvent = (name: 'blur' | 'focus') => act(async () => {
  window.dispatchEvent(new Event(name));
});

async function unfocusedPrompt() {
  await mount(true);
  await act(async () => {
    input().focus();
    setFieldValue(input(), 'Draft edit please', 6);
    input().setSelectionRange(6, 10, 'backward');
    blur();
  });
  expect(document.activeElement).toBe(document.body);
}

it.each(['caret', 'selection'])('restores the same untouched %s once per paired window return without editing', async mode => {
  await unfocusedPrompt();
  const field = input();
  if (mode === 'caret') field.setSelectionRange(6, 6);
  const state = () => [field.value, field.selectionStart, field.selectionEnd, field.selectionDirection];
  const before = state();
  const onInput = vi.fn();
  field.addEventListener('input', onInput);
  const saved = loadDrafts();
  await windowEvent('focus');
  expect(document.activeElement).toBe(document.body);
  await windowEvent('blur');
  await windowEvent('focus');
  expect(document.activeElement).toBe(field);
  expect(state()).toEqual(before);
  expect(onInput).not.toHaveBeenCalled();
  expect(loadDrafts()).toEqual(saved);
  expect(bridge.invoke.mock.calls.some(([name]) => ['read_clipboard', 'search_workspace_files'].includes(name))).toBe(false);
  await focusBody();
  await windowEvent('focus');
  expect(document.activeElement).toBe(document.body);
});

it.each(['switch', 'editor change', 'selection change', 'other focus', 'reader', 'IME', 'permission', 'dock', 'menu', 'reading', 'no focus'])(
  'leaves the composer alone after window blur followed by %s', async change => {
    if (change === 'reader') localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ screenReader: 'on' }));
    await unfocusedPrompt();
    if (change === 'IME') document.body.dispatchEvent(new Event('compositionstart', { bubbles: true }));
    await windowEvent('blur');
    if (change === 'switch') {
      await act(async () => get('.session-row[data-session-id="' + SESSION_ID_2 + '"]').click());
      expect(bridge.invoke).toHaveBeenCalledWith('load_session', { sessionId: SESSION_ID_2, target: { workspace: '/work/demo', created_at: session().created_at, parent_id: null } });
      await focusBody();
    }
    if (change === 'editor change') {
      await act(async () => { setFieldValue(input(), 'Edited', 6); });
      await act(async () => {
        setFieldValue(input(), 'Draft edit please', 6);
        input().setSelectionRange(6, 10, 'backward');
        blur();
      });
    }
    if (change === 'selection change') input().setSelectionRange(2, 3);
    if (change === 'other focus') {
      await act(async () => { get('.workbench-scroll').focus(); });
      await focusBody();
    }
    if (change === 'permission') await act(async () => permission());
    if (change === 'dock') {
      expect(await key('j', { ctrlKey: true })).toBe(true);
      await focusBody();
    }
    if (change === 'menu') {
      const menu = container.appendChild(document.createElement('div'));
      menu.setAttribute('role', 'menu');
    }
    if (change === 'reading') document.getSelection()!.selectAllChildren(get('.turn-bubble-text'));
    if (change === 'no focus') vi.mocked(document.hasFocus).mockReturnValue(false);
    const before = document.activeElement;
    await windowEvent('focus');
    expect(document.activeElement).not.toBe(input());
    expect(document.activeElement).toBe(before);
    if (change === 'reading') expect(document.getSelection()?.toString()).toContain('Read me');
    if (change !== 'switch') expect(input().value).toBe('Draft edit please');
  },
);

it('consumes hidden and interrupted returns without reusing a stale focus request later', async () => {
  await unfocusedPrompt();
  await windowEvent('blur');
  const hidden = vi.spyOn(document, 'hidden', 'get').mockReturnValue(true);
  await windowEvent('focus');
  expect(document.activeElement).toBe(document.body);
  hidden.mockRestore();
  await windowEvent('focus');
  expect(document.activeElement).toBe(document.body);
  await windowEvent('blur');
  document.body.dispatchEvent(new Event('pointerdown', { bubbles: true }));
  await windowEvent('focus');
  expect(document.activeElement).toBe(document.body);
  await windowEvent('blur');
  await windowEvent('focus');
  expect(document.activeElement).toBe(input());
});

it('honors a focus listener opening a permission prompt on window return', async () => {
  await unfocusedPrompt();
  const selection = input().selectionStart;
  input().addEventListener('focus', permission, { once: true });
  await windowEvent('blur');
  await windowEvent('focus');
  expect(get('[role=alertdialog] .permission-target')?.textContent).toBe('workspace.txt');
  expect(document.activeElement).not.toBe(input());
  expect(input().value).toBe('Draft edit please');
  expect(input().selectionStart).toBe(selection);
});
