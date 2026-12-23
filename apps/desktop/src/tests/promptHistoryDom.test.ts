// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { App } from '../App';
import { ShellComposer } from '../components/ShellComposer';
import type { AgentEvent } from '../contract';
import { PROMPT_HISTORY_STORAGE_KEY } from '../lib/drafts';
import { setFieldValue } from '../lib/fieldEdit';
import { effectiveKeymap } from '../lib/keymap';
import { draftAt, loadWorkspaceDrafts } from '../lib/workspaceDrafts';
import { SESSION_ID, session, snapshot } from './fixtures';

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

describe('Shift+Up sent-prompt browser', () => {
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
