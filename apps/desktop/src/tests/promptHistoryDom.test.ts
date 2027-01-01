// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { App } from '../App';
import { PromptHistory } from '../components/PromptHistory';
import { ShellComposer } from '../components/ShellComposer';
import type { AgentEvent } from '../contract';
import { MAX_DRAFT_LENGTH, PROMPT_HISTORY_STORAGE_KEY, draftStorageKey, loadDraftState, loadPromptHistory } from '../lib/drafts';
import { enqueuePrompt, saveQueueStore } from '../lib/followups';
import { setFieldValue } from '../lib/fieldEdit';
import { observeMousePosition } from '../lib/mousePosition';
import { effectiveKeymap } from '../lib/keymap';
import { PREFS_STORAGE_KEY } from '../lib/preferences';
import { draftAt, loadWorkspaceDrafts } from '../lib/workspaceDrafts';
import { SESSION_ID, SESSION_ID_2, session, snapshot } from './fixtures';

const host = vi.hoisted(() => ({
  invoke: vi.fn(),
  agent: null as null | ((event: { payload: AgentEvent }) => void),
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: host.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, receive: typeof host.agent) => {
    if (name === 'agent-event') host.agent = receive;
    return () => {};
  },
}));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));

const recent = ['Fix the missing column', 'Review\nrelease checks', 'Add the release tag'];
const workspace = '/work/first';
const editor = () => document.querySelector<HTMLTextAreaElement>('.composer-input')!;
const filter = () => document.querySelector<HTMLInputElement>('[aria-label="Search sent prompts"]')!;
const rows = () => Array.from(document.querySelectorAll<HTMLElement>('.prompt-history [role="option"]'));
const saved = () => draftAt(loadWorkspaceDrafts(), workspace)?.text;
let root: Root;
let container: HTMLDivElement;
let current: string;

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  localStorage.clear();
  current = workspace;
  host.agent = null;
  host.invoke.mockReset().mockImplementation(async (cmd: string) => {
    switch (cmd) {
      case 'bootstrap': return snapshot({ workspace_path: current, session: null, sessions: [] });
      case 'get_home_overview': return { workspace_path: current, sessions: [], projects: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_projects':
      case 'list_empty_sessions':
      case 'pending_questions':
      case 'pending_secret_requests': return [];
      default: throw Error('Unexpected command ' + cmd);
    }
  });
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  vi.unstubAllGlobals();
  localStorage.clear();
});

async function mount(entries = recent) {
  localStorage.setItem(PROMPT_HISTORY_STORAGE_KEY, JSON.stringify({ version: 1, prompts: entries }));
  await act(async () => root.render(createElement(App)));
  act(() => editor().focus());
}
function key(field: HTMLElement, name: string, extra: KeyboardEventInit = {}) {
  const event = new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key: name, code: name, ...extra });
  act(() => { field.dispatchEvent(event); });
  return event.defaultPrevented;
}
function open() {
  act(() => editor().focus());
  expect(key(editor(), 'ArrowUp', { shiftKey: true })).toBe(true);
  expect(filter()).not.toBeNull();
  expect(document.activeElement).toBe(filter());
}
function type(field: HTMLInputElement | HTMLTextAreaElement, text: string) {
  act(() => setFieldValue(field, text, text.length));
}
function noSend() {
  const actions = host.invoke.mock.calls.map(([cmd]) => cmd).filter((cmd) =>
    /^(send|steer|queue|run|execute|set_secret|complete_setup)/.test(cmd));
  expect(actions).toEqual([]);
}

function historyViewport(count = 2) {
  const list = document.querySelector<HTMLElement>('.prompt-history-list')!;
  Object.defineProperty(list, 'clientHeight', { value: count * 32 });
  list.getBoundingClientRect = () => new DOMRect(0, 80, 220, list.clientHeight);
  rows().forEach((row, index) => {
    Object.defineProperties(row, { offsetTop: { value: index * 32 }, offsetHeight: { value: 32 } });
    row.getBoundingClientRect = () => new DOMRect(0, 80 + row.offsetTop - list.scrollTop, 220, 32);
  });
  list.scrollTop = 32;
  return list;
}

describe('Shift+Up sent-prompt browser', () => {
  it('keeps the chosen source slot across narrower and wider filters even when labels repeat', async () => {
    const duplicate = 'Build release 東京';
    await mount(['Fix columns', duplicate, 'Fix a typo', duplicate]);
    open();
    type(filter(), 'i');
    for (let i = 0; i < 3; i++) key(filter(), 'ArrowDown');
    const last = rows()[3]!;
    expect(last.getAttribute('aria-selected')).toBe('true');
    type(filter(), 'build');
    expect(rows().map(el => el.textContent)).toEqual([duplicate, duplicate]);
    expect(rows()[1]).toBe(last);
    expect(filter().getAttribute('aria-activedescendant')).toBe(last.id);
    type(filter(), 'I');
    expect(rows()[3]).toBe(last);
    expect(filter().getAttribute('aria-activedescendant')).toBe(last.id);
    expect(editor().value).toBe('');
    expect(saved()).toBeUndefined();
    expect(key(filter(), 'Enter')).toBe(true);
    expect(editor().value).toBe(duplicate);
    noSend();
  });

  it('forgets choices when they disappear or the query clears and keeps default matches fresh', async () => {
    await mount();
    open();
    type(filter(), 'release');
    key(filter(), 'ArrowDown');
    expect(editor().placeholder).toBe(recent[2]);
    type(filter(), 'checks');
    expect(editor().placeholder).toBe(recent[1]);
    type(filter(), 'release');
    expect(editor().placeholder).toBe(recent[1]);
    type(filter(), 'e');
    expect(editor().placeholder).toBe(recent[0]);
    key(filter(), 'ArrowDown');
    type(filter(), '');
    expect(editor().placeholder).toBe(recent[0]);
    key(filter(), 'Escape');
    expect(saved()).toBeUndefined();
    noSend();
  });

  it('does not hand a filtered selection to a replacement history with the same rows', async () => {
    const onClose = vi.fn();
    const show = (entries: string[]) => act(() => root.render(createElement(PromptHistory, {
      entries, editor: { current: null }, keymap: effectiveKeymap({}, false), onClose,
    })));
    show(recent);
    type(filter(), 're');
    key(filter(), 'ArrowDown');
    type(filter(), 'release');
    expect(rows()[1]!.getAttribute('aria-selected')).toBe('true');
    show([...recent].reverse());
    expect(filter().hasAttribute('aria-activedescendant')).toBe(false);
    expect(key(filter(), 'Enter')).toBe(true);
    expect(onClose).not.toHaveBeenCalled();
    key(filter(), 'ArrowDown');
    key(filter(), 'Enter');
    expect(onClose).toHaveBeenCalledExactlyOnceWith(recent[2], true);
  });

  it('retains a live shell choice while composing a filter without running the command', async () => {
    host.invoke.mockResolvedValue({ success: true, output: 'synthetic' });
    await act(async () => root.render(createElement(ShellComposer, {
      sessionId: SESSION_ID, workspace, focusSignal: 0, locked: false,
      keymap: effectiveKeymap({}, false), onExit: vi.fn(),
    })));
    for (const command of ['ls docs', 'ls src']) {
      type(editor(), command);
      await act(async () => { key(editor(), 'Enter'); });
    }
    expect(key(editor(), 'ArrowUp', { shiftKey: true })).toBe(true);
    const search = document.querySelector<HTMLInputElement>('.prompt-history input')!;
    type(search, 'l');
    key(search, 'ArrowDown');
    act(() => { search.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true })); });
    type(search, 'ls');
    key(search, 'Enter');
    expect(editor().value).toBe('');
    act(() => { search.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true })); });
    key(search, 'Tab');
    expect(editor().value).toBe('ls docs');
    expect(host.invoke).toHaveBeenCalledTimes(2);
    expect(loadPromptHistory()).toEqual([]);
  });

  it('withholds old wrappers and commands from search and arrow recall without changing saved rows', async () => {
    const old = ['Quoted context:\n> previously sent\n\nA question', '!tool', '/local:inspect raw',
      'See @f.txt [local context 1 of 1, file]', 'Keep this question', 'API_KEY=value'];
    await mount(old);
    expect(key(editor(), 'ArrowUp')).toBe(true);
    expect(editor().value).toBe('Keep this question');
    expect(key(editor(), 'ArrowDown')).toBe(true);
    open();
    expect(rows().map(row => row.textContent)).toEqual(['Keep this question']);
    type(filter(), 'previously sent');
    expect(rows()).toEqual([]);
    expect(loadPromptHistory()).toEqual(old);
    noSend();
  });

  it.each(['Enter', 'Tab', 'focus'])('rechecks visibility before %s even if scroll has not fired', async how => {
    await mount();
    open();
    const list = historyViewport();
    if (how !== 'focus') {
      expect(key(filter(), how)).toBe(true);
      expect(document.activeElement).toBe(filter());
      expect(filter().hasAttribute('aria-activedescendant')).toBe(false);
      expect(list.scrollTop).toBe(32);
      expect(editor().placeholder).not.toBe(recent[0]);
    }
    act(() => editor().focus());
    expect(filter()).toBeNull();
    expect(editor().value).toBe('');
    expect(saved()).toBeUndefined();
    noSend();
  });

  it.each(['ArrowDown', 'ArrowUp'])('recovers from scrolling with %s at a visible edge', async arrow => {
    await mount();
    open();
    const list = historyViewport();
    const point = { bubbles: true, clientX: 10, clientY: 95 };
    act(() => {
      list.dispatchEvent(new WheelEvent('wheel', point));
      list.dispatchEvent(new Event('scroll'));
    });
    expect(filter().hasAttribute('aria-activedescendant')).toBe(false);
    act(() => { rows()[1]!.dispatchEvent(new MouseEvent('pointermove', point)); });
    expect(filter().hasAttribute('aria-activedescendant')).toBe(false);
    expect(key(filter(), 'Enter')).toBe(true);
    expect(key(filter(), 'Tab')).toBe(true);
    expect(editor().value).toBe('');
    expect(key(filter(), arrow)).toBe(true);
    const index = arrow === 'ArrowDown' ? 1 : 2;
    expect(filter().getAttribute('aria-activedescendant')).toBe(rows()[index]!.id);
    expect(editor().placeholder).toBe(recent[index]);
    expect(list.scrollTop).toBe(32);
    expect(key(filter(), 'Enter')).toBe(true);
    expect(editor().value).toBe(recent[index]);
    noSend();
  });

  it.each([false, true])('ignores WebKit replay at the pre-open coordinates during recall (shell: %s)', shell => {
    const stop = observeMousePosition();
    const move = (to: Element, x: number, options: PointerEventInit = {}) => act(() => {
      to.dispatchEvent(new PointerEvent('pointermove', {
        bubbles: true, isPrimary: true, pointerType: 'mouse', clientX: x, clientY: 115, ...options,
      }));
    });
    const close = vi.fn();
    const entries = shell ? ['ls one', 'ls two', 'ls three'] : recent;
    try {
      move(document.body, 32);
      act(() => root.render(createElement(PromptHistory, {
        shell, entries, editor: { current: null }, keymap: effectiveKeymap({}, false), onClose: close,
      })));
      const field = document.querySelector<HTMLInputElement>('.prompt-history input')!;
      key(field, 'ArrowDown');
      const list = historyViewport();
      act(() => { list.dispatchEvent(new Event('scroll')); });
      const target = rows()[2]!;
      for (const init of [{ pointerType: 'touch' }, { isPrimary: false }, { ctrlKey: true }, { buttons: 1 }]) {
        move(target, 5, init);
      }
      move(target, 32);
      expect(field.getAttribute('aria-activedescendant')).toBe(rows()[1]!.id);
      act(() => { list.dispatchEvent(new WheelEvent('wheel', { bubbles: true, clientX: 40, clientY: 115 })); });
      move(target, 40.8);
      expect(field.getAttribute('aria-activedescendant')).toBe(rows()[1]!.id);
      move(target, 41);
      expect(field.getAttribute('aria-activedescendant')).toBe(target.id);
      move(rows()[0]!, 42);
      expect(field.getAttribute('aria-activedescendant')).toBe(target.id);
      expect(close).not.toHaveBeenCalled();
      key(field, 'Enter');
      expect(close).toHaveBeenCalledExactlyOnceWith(entries[2], true);
      noSend();
    } finally {
      stop();
    }
  });

  it('accepts a deliberate visible click after scrolling, but leaves composition alone', async () => {
    await mount();
    open();
    const list = historyViewport();
    act(() => {
      list.dispatchEvent(new Event('scroll'));
      filter().dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true }));
    });
    const move = () => rows()[2]!.dispatchEvent(new MouseEvent('pointermove', { bubbles: true, clientY: 122 }));
    act(() => { move(); rows()[2]!.click(); });
    expect(filter().hasAttribute('aria-activedescendant')).toBe(false);
    expect(editor().value).toBe('');
    act(() => { filter().dispatchEvent(new CompositionEvent('compositionend', { bubbles: true })); });
    act(() => { move(); });
    expect(filter().getAttribute('aria-activedescendant')).toBe(rows()[2]!.id);
    act(() => rows()[1]!.click());
    expect(editor().value).toBe(recent[1]);
    noSend();
  });

  it('cancels only on a fresh Ctrl+G and never replaces the draft during composition', async () => {
    await mount();
    open();
    type(filter(), 'release');
    const ctrl = { ctrlKey: true, code: 'KeyG' };
    expect(key(filter(), 'g', { ...ctrl, repeat: true })).toBe(true);
    expect(key(filter(), 'Escape', { repeat: true })).toBe(true);
    expect(key(filter(), 'g', { ...ctrl, shiftKey: true })).toBe(false);
    expect(document.activeElement).toBe(filter());
    act(() => { filter().dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true })); });
    expect(key(filter(), 'g', ctrl)).toBe(false);
    expect(document.activeElement).toBe(filter());
    act(() => { filter().dispatchEvent(new CompositionEvent('compositionend', { bubbles: true })); });
    expect(key(filter(), 'g', ctrl)).toBe(true);
    expect(filter()).toBeNull();
    expect(document.activeElement).toBe(editor());
    expect(editor().value).toBe('');
    expect(saved()).toBeUndefined();
    noSend();
  });

  it('returns to editing on Escape without accepting the highlighted row on focus restoration', async () => {
    await mount();
    open();
    type(filter(), 'release');
    key(filter(), 'ArrowDown');
    expect(editor().placeholder).toBe(recent[2]);
    for (const modifier of ['shiftKey', 'ctrlKey', 'altKey', 'metaKey']) {
      expect(key(filter(), 'ArrowUp', { [modifier]: true })).toBe(false);
      expect(editor().placeholder).toBe(recent[2]);
    }
    filter().setSelectionRange(1, 3);
    expect(key(filter(), 'Enter')).toBe(true);
    expect(key(filter(), 'Tab')).toBe(true);
    expect(document.activeElement).toBe(filter());
    expect(editor().value).toBe('');
    expect(key(filter(), 'Escape')).toBe(true);
    expect(filter()).toBeNull();
    expect(document.activeElement).toBe(editor());
    expect(editor().value).toBe('');
    expect(saved()).toBeUndefined();
    open();
    expect(editor().placeholder).toBe(recent[0]);
    expect(key(filter(), 'Escape')).toBe(true);
    expect(editor().value).toBe('');
    expect(saved()).toBeUndefined();
    noSend();
  });

  it('uses the shell keymap for reviewed command history without re-running anything', async () => {
    host.invoke.mockImplementation(async (cmd: string) => {
      if (cmd !== 'run_session_shell') throw Error('Unexpected command ' + cmd);
      return { success: true, output: 'offline' };
    });
    await act(async () => root.render(createElement(ShellComposer, {
      sessionId: SESSION_ID, workspace, focusSignal: 0, locked: false,
      keymap: effectiveKeymap({ quickOpen: ['Ctrl+P'] }, true), onExit: vi.fn(),
    })));
    const commands = ['pwd', 'ls'];
    for (const command of commands) {
      type(editor(), command);
      await act(async () => { key(editor(), 'Enter'); });
    }
    expect(key(editor(), 'ArrowUp', { shiftKey: true })).toBe(true);
    const search = document.querySelector<HTMLInputElement>('.prompt-history input')!;
    expect(search.getAttribute('aria-keyshortcuts')).toBe('Control+N');
    expect(key(search, 'n', { ctrlKey: true, code: 'KeyN' })).toBe(true);
    expect(key(search, 'p', { ctrlKey: true, code: 'KeyP' })).toBe(false);
    expect(rows()[1]!.getAttribute('aria-selected')).toBe('true');
    expect(editor().value).toBe('');
    expect(key(search, 'Enter')).toBe(true);
    expect(editor().value).toBe('pwd');
    expect(document.activeElement).toBe(editor());
    expect(host.invoke.mock.calls.map(([cmd, args]) => [cmd, args.command])).toEqual(
      commands.map(command => ['run_session_shell', command]));
    type(editor(), '');
    expect(key(editor(), 'ArrowUp', { shiftKey: true })).toBe(true);
    const reopened = document.querySelector<HTMLInputElement>('.prompt-history input')!;
    const list = historyViewport(1);
    act(() => { list.dispatchEvent(new Event('scroll')); });
    expect(key(reopened, 'Enter')).toBe(true);
    expect(editor().value).toBe('');
    expect(reopened.hasAttribute('aria-activedescendant')).toBe(false);
    expect(key(reopened, 'n', { ctrlKey: true, code: 'KeyN' })).toBe(true);
    expect(reopened.getAttribute('aria-activedescendant')).toBe(rows()[1]!.id);
    act(() => editor().focus());
    expect(editor().value).toBe('');
    expect(host.invoke).toHaveBeenCalledTimes(commands.length);
  });

  it('previews newest first, clamps arrows and highlights literal matching text without changing the draft', async () => {
    await mount();
    open();
    expect(rows().map((el) => el.textContent)).toEqual(recent);
    expect(filter().getAttribute('aria-activedescendant')).toBe(rows()[0]!.id);
    expect(editor().placeholder).toBe(recent[0]);
    key(filter(), 'ArrowUp');
    expect(editor().placeholder).toBe(recent[0]);
    for (let i = 0; i < 5; i++) key(filter(), 'ArrowDown');
    expect(editor().placeholder).toBe(recent[2]);
    type(filter(), 'ReLeAsE');
    expect(rows()).toHaveLength(2);
    expect(rows()[0]?.querySelector('mark')?.textContent).toBe('release');
    expect(rows()[0]?.getAttribute('aria-selected')).toBe('true');
    expect(editor().placeholder).toBe(recent[1]);
    expect(editor().value).toBe('');
    expect(saved()).toBeUndefined();
    type(filter(), 'no match');
    expect(rows()).toHaveLength(0);
    expect(filter().hasAttribute('aria-activedescendant')).toBe(false);
    expect(document.body.textContent).toContain('No matching prompts');
    expect(key(filter(), 'Enter')).toBe(true);
    expect(document.activeElement).toBe(filter());
    expect(key(filter(), 'Escape')).toBe(true);
    expect(document.activeElement).toBe(editor());
    expect(filter()).toBeNull();
    expect(editor().value).toBe('');
    expect(saved()).toBeUndefined();
    expect(JSON.parse(localStorage.getItem(PROMPT_HISTORY_STORAGE_KEY)!).prompts).toEqual(recent);
    noSend();
  });

  it.each(['Enter', 'Tab', 'editor', 'row'])('keeps a plain editable draft on %s, without sending it', async (pick) => {
    await mount();
    open();
    key(filter(), 'ArrowDown');
    if (pick === 'row') act(() => rows()[1]!.click());
    else if (pick === 'editor') act(() => editor().focus());
    else expect(key(filter(), pick)).toBe(true);
    expect(filter()).toBeNull();
    expect(document.activeElement).toBe(editor());
    expect(editor().value).toBe(recent[1]);
    expect(editor().selectionStart).toBe(recent[1]!.length);
    expect(saved()).toBe(recent[1]);
    key(editor(), 'Enter', { repeat: true });
    type(editor(), 'edited');
    expect(saved()).toBe('edited');
    noSend();
  });

  it('dismisses on outside focus, outside pointer or window loss without saving a preview', async () => {
    await mount();
    const outside = document.createElement('button');
    container.appendChild(outside);
    open();
    act(() => outside.focus());
    expect(document.activeElement).toBe(outside);
    expect(filter()).toBeNull();
    open();
    act(() => { outside.dispatchEvent(new Event('pointerdown', { bubbles: true })); });
    expect(filter()).toBeNull();
    open();
    act(() => { window.dispatchEvent(new Event('blur')); });
    expect(filter()).toBeNull();
    expect(editor().value).toBe('');
    expect(saved()).toBeUndefined();
    noSend();
  });

  it('keeps native selection, ordinary Up/Down and composition intact', async () => {
    await mount();
    expect(key(editor(), 'ArrowUp', { shiftKey: true, isComposing: true })).toBe(false);
    expect(key(editor(), 'ArrowUp', { shiftKey: true, repeat: true })).toBe(false);
    expect(key(editor(), 'ArrowUp', { shiftKey: true, ctrlKey: true })).toBe(false);
    type(editor(), 'draft');
    editor().setSelectionRange(0, 5);
    expect(key(editor(), 'ArrowUp', { shiftKey: true })).toBe(false);
    expect(editor().selectionEnd).toBe(5);
    editor().setSelectionRange(0, 0);
    expect(key(editor(), 'ArrowUp', { shiftKey: true })).toBe(false);
    expect(filter()).toBeNull();
    expect(key(editor(), 'ArrowUp')).toBe(true);
    expect(editor().value).toBe(recent[0]);
    expect(key(editor(), 'ArrowDown')).toBe(true);
    expect(editor().value).toBe('draft');
    type(editor(), '');
    open();
    key(filter(), 'Enter', { isComposing: true });
    key(filter(), 'Enter', { repeat: true });
    expect(document.activeElement).toBe(filter());
    expect(editor().value).toBe('');
    noSend();
  });

  it('keeps the replacement draft when the old prompt or owner changes during preview', async () => {
    // Only an event for a displayed session can replace that display.
    const fallback = host.invoke.getMockImplementation()!;
    host.invoke.mockImplementation(async (cmd: string) => cmd === 'bootstrap' ?
      snapshot({ workspace_path: current, session: session(), sessions: [session()] }) : fallback(cmd));
    await mount();
    open();
    const stale = rows()[1]!;
    type(editor(), 'arrived while open');
    expect(filter()).toBeNull();
    act(() => stale.click());
    expect(editor().value).toBe('arrived while open');
    type(editor(), '');
    open();
    const previous = filter();
    current = '/work/other';
    await act(async () => { host.agent!({ payload: {
      type: 'turn_finished', session_id: SESSION_ID, reason: 'completed', steps: 1,
    } }); });
    expect(host.invoke.mock.calls.filter(([cmd]) => cmd === 'bootstrap')).toHaveLength(2);
    expect(filter()).toBeNull();
    key(previous, 'Enter');
    expect(editor().value).toBe('');
    expect(draftAt(loadWorkspaceDrafts(), current)?.text).toBeUndefined();
    noSend();
  });

  it.each([[], ['/connect secret', '/secret EXAMPLE', '!pwd', '/worktree create branch']].map((entries) => ({ entries })))(
    'does not open when the available rows are empty or protected ($entries)', async ({ entries }) => {
      await mount(entries);
      expect(key(editor(), 'ArrowUp', { shiftKey: true })).toBe(false);
      expect(filter()).toBeNull();
      noSend();
    });
});

describe('plain Up and Down sent-prompt recall', () => {
  it('leaves soft wraps, held movement, modifiers, selections and composition to the editor', async () => {
    await mount();
    const field = editor();
    const text = 'Review the 🐈 changes. '.repeat(64);
    type(field, text);
    for (const pos of [1, 315, text.length]) {
      field.setSelectionRange(pos, pos);
      expect(key(field, 'ArrowUp')).toBe(false);
      expect(key(field, 'ArrowDown')).toBe(false);
    }
    field.setSelectionRange(0, 50, 'backward');
    expect(key(field, 'ArrowUp')).toBe(false);
    expect([field.selectionStart, field.selectionEnd, field.selectionDirection]).toEqual([0, 50, 'backward']);
    field.setSelectionRange(0, 0);
    for (const extra of [{ repeat: true }, { isComposing: true }, { keyCode: 229 },
      { shiftKey: true }, { altKey: true }, { ctrlKey: true }, { metaKey: true }]) {
      expect(key(field, 'ArrowUp', extra)).toBe(false);
    }
    act(() => field.blur());
    expect(key(field, 'ArrowUp')).toBe(false);
    expect(field.value).toBe(text);
    expect(saved()).toBe(text);
    noSend();
  });

  it('restores the parked viewport and ignores middle-of-text arrows in multiline or wrapped previews', async () => {
    await mount();
    const field = editor();
    const text = 'Untouched draft\n'.repeat(32);
    type(field, text);
    field.setSelectionRange(0, 0);
    field.scrollTop = 137;
    expect(key(field, 'ArrowUp')).toBe(true);
    expect(field.value).toBe(recent[0]);
    expect(field.selectionStart).toBe(field.value.length);
    expect(key(field, 'ArrowUp')).toBe(true);
    expect(field.value).toBe(recent[1]);
    for (const offset of [1, field.value.length - 1]) {
      field.setSelectionRange(offset, offset);
      expect(key(field, 'ArrowDown')).toBe(false);
      expect(key(field, 'ArrowUp')).toBe(false);
    }
    field.setSelectionRange(0, 0);
    expect(key(field, 'ArrowDown')).toBe(true);
    expect(field.value).toBe(recent[0]);
    expect(key(field, 'ArrowDown')).toBe(true);
    expect(field.value).toBe(text);
    expect([field.selectionStart, field.selectionEnd, field.scrollTop]).toEqual([0, 0, 137]);
    expect(saved()).toBe(text);
    noSend();
  });

  it('restores an oversized draft and its offset without adding it to saved data', async () => {
    await mount();
    const field = editor();
    const text = 'x'.repeat(MAX_DRAFT_LENGTH + 1);
    type(field, text);
    field.setSelectionRange(0, 0);
    field.scrollTop = 899;
    expect(key(field, 'ArrowUp')).toBe(true);
    expect(field.value).toBe(recent[0]);
    expect(key(field, 'ArrowDown')).toBe(true);
    expect(field.value).toBe(text);
    expect([field.selectionStart, field.selectionEnd, field.scrollTop]).toEqual([0, 0, 899]);
    expect(saved()).toBeUndefined();
    expect(loadPromptHistory()).toEqual(recent);
    noSend();
  });

  it('lets the user pass an @mention without opening completions and keeps edits when recall ends', async () => {
    await mount(['@unresolved', 'Next prompt']);
    type(editor(), 'Original');
    editor().setSelectionRange(0, 0);
    expect(key(editor(), 'ArrowUp')).toBe(true);
    expect(editor().value).toBe('@unresolved');
    expect(editor().getAttribute('aria-expanded')).toBe('false');
    expect(key(editor(), 'ArrowUp')).toBe(true);
    expect(editor().value).toBe('Next prompt');
    type(editor(), 'Next prompt plus edits');
    expect(key(editor(), 'ArrowDown')).toBe(false);
    expect(saved()).toBe('Next prompt plus edits');
    expect(loadPromptHistory()).toEqual(['@unresolved', 'Next prompt']);
    noSend();
  });

  it.each([false, true])('exits recall before a delayed tab switch and keeps the parked position (worker %s)', async worker => {
    const shown = session();
    const other = session({ id: SESSION_ID_2, title: 'Other', parent_id: worker ? shown.id : null });
    const board = (selected: typeof shown) => snapshot({
      workspace_path: workspace, session: selected, sessions: [shown, other],
    });
    localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
      openTabs: [{ id: 'here', sessionId: shown.id }, { id: 'there', sessionId: other.id }],
      activeTabId: 'here',
    }));
    const fallback = host.invoke.getMockImplementation()!;
    let finish!: () => void;
    host.invoke.mockImplementation(async (cmd: string, args: { sessionId: string }) => {
      if (cmd === 'get_session_archives') return {};
      if (cmd === 'bootstrap') return board(shown);
      if (cmd === 'load_session') {
        if (args.sessionId === shown.id) return board(shown);
        await new Promise<void>(resolve => { finish = resolve; });
        return board(other);
      }
      return fallback(cmd);
    });
    const tab = (id: string) => act(async () => {
      container.querySelector<HTMLButtonElement>('[role="tab"][data-tab-id="' + id + '"]')!.click();
    });
    await mount();
    const text = 'Keep this draft\n'.repeat(50);
    type(editor(), text);
    editor().setSelectionRange(0, 0);
    editor().scrollTop = 123;
    expect(key(editor(), 'ArrowUp')).toBe(true);
    expect(editor().value).toBe(recent[0]);
    await tab('there');
    expect(editor().value).toBe(text);
    expect([editor().selectionStart, editor().scrollTop]).toEqual([0, 123]);
    await act(async () => finish());
    if (worker) expect(editor()).toBeNull();
    else expect(editor().value).toBe('');
    await tab('here');
    expect(editor().value).toBe(text);
    expect([editor().selectionStart, editor().scrollTop]).toEqual([0, 123]);
    expect(key(editor(), 'ArrowDown')).toBe(false);
    noSend();
  });

  it.each(['workspace', 'timestamp'])('discards the recalled entry and parked text on a different %s under the same id', async field => {
    let shown = session();
    const fallback = host.invoke.getMockImplementation()!;
    host.invoke.mockImplementation(async (cmd: string) => cmd === 'bootstrap'
      ? snapshot({ workspace_path: current, session: shown, sessions: [shown] })
      : fallback(cmd));
    await mount();
    const owner = { kind: 'chat', sessionId: SESSION_ID, workspace: current, createdAt: shown.created_at };
    type(editor(), 'Unsaved in the old chat');
    editor().setSelectionRange(0, 0);
    expect(key(editor(), 'ArrowUp')).toBe(true);
    expect(editor().value).toBe(recent[0]);
    if (field === 'workspace') current = '/work/other';
    else shown = { ...shown, created_at: shown.created_at + 1 };
    await act(async () => { host.agent!({ payload: {
      type: 'turn_finished', session_id: SESSION_ID, reason: 'completed', steps: 1,
    } }); });
    expect(editor().value).toBe('');
    expect(editor().readOnly || editor().disabled).toBe(true);
    expect(key(editor(), 'ArrowDown')).toBe(true);
    expect(editor().value).toBe('');
    expect(container.textContent).not.toContain('Unsaved in the old chat');
    await act(async () => container.querySelector<HTMLElement>('.steer-recovery summary')!.click());
    expect(container.querySelector('[aria-label="Saved draft"]')?.textContent).toBe('Unsaved in the old chat');
    expect(editor().value).toBe('');
    const saved = loadDraftState();
    expect(saved.drafts[draftStorageKey(SESSION_ID)]).toBe('Unsaved in the old chat');
    expect(saved.owners.get(SESSION_ID)).toEqual(owner);
    noSend();
  });

  it('holds the original order through a background queue delivery, then uses the new order on re-entry', async () => {
    const shown = session();
    const hidden = session({ id: SESSION_ID_2, title: 'Busy chat' });
    const target = { kind: 'chat' as const, workspace, sessionId: hidden.id, createdAt: hidden.created_at };
    saveQueueStore(enqueuePrompt({}, hidden.id, 'Background follow-up', { target }).store);
    const fallback = host.invoke.getMockImplementation()!;
    host.invoke.mockImplementation(async (cmd: string) => {
      if (cmd === 'bootstrap') return snapshot({
        workspace_path: workspace, session: shown, sessions: [shown, hidden], busy: true,
        running_session_id: SESSION_ID, running_session_ids: [SESSION_ID, SESSION_ID_2],
      });
      if (cmd === 'send_prompt_to_session') return { session_id: hidden.id };
      return fallback(cmd);
    });
    await mount();
    type(editor(), 'Visible draft');
    editor().setSelectionRange(0, 0);
    expect(key(editor(), 'ArrowUp')).toBe(true);
    expect(editor().value).toBe(recent[0]);
    await act(async () => { host.agent!({ payload: {
      type: 'turn_finished', session_id: SESSION_ID_2, reason: 'completed', steps: 1,
    } }); });
    expect(loadPromptHistory()).toEqual(['Background follow-up', ...recent]);
    expect(editor().value).toBe(recent[0]);
    expect(key(editor(), 'ArrowUp')).toBe(true);
    expect(editor().value).toBe(recent[1]);
    expect(key(editor(), 'ArrowDown')).toBe(true);
    expect(editor().value).toBe(recent[0]);
    expect(key(editor(), 'ArrowDown')).toBe(true);
    expect(editor().value).toBe('Visible draft');
    expect(editor().selectionStart).toBe(0);
    expect(key(editor(), 'ArrowUp')).toBe(true);
    expect(editor().value).toBe('Background follow-up');
    expect(host.invoke.mock.calls.filter(([cmd]) => /^(send|steer)/.test(cmd))).toEqual([
      ['send_prompt_to_session', { sessionId: SESSION_ID_2, prompt: 'Background follow-up', queueTarget: target }],
    ]);
  });
});

it('refines by a visible multilingual phrase and recalls only the chosen original prompt', async () => {
  const phrase = 'İstanbul\n\n  Cafe\u0301';
  const chosen = 'Second ' + phrase + ' 👩🏽‍💻';
  const entries = ['First İstanbul café', chosen, 'Quoted context:\n> ' + phrase + '\n\nprivate'];
  await mount(entries);
  open();
  type(filter(), 'i\u0307stan');
  expect(rows()).toHaveLength(2);
  key(filter(), 'ArrowDown');
  const id = rows()[1]!.id;
  type(filter(), 'i\u0307stanbul café');
  expect(filter().getAttribute('aria-activedescendant')).toBe(id);
  expect(rows()[1]!.querySelector('mark')?.textContent).toBe(phrase);
  expect(editor().placeholder).toBe(chosen);
  expect(saved()).toBeUndefined();
  expect(key(filter(), 'Tab')).toBe(true);
  expect(editor().value).toBe(chosen);
  expect(saved()).toBe(chosen);
  expect(loadPromptHistory()).toEqual(entries);
  noSend();
});
