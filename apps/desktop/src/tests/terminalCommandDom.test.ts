// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { TerminalPanelProps } from '../components/TerminalPanel';
import { PREFS_STORAGE_KEY } from '../lib/preferences';
import { draftStorageKey, saveDrafts } from '../lib/drafts';
import { snapshot, session } from './fixtures';

const { invoke, warm } = vi.hoisted(() => ({ invoke: vi.fn(), warm: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));
vi.mock('../components/TerminalPanel', async () => {
  const react = await import('react');
  return {
    TerminalPanel({ newTabRef, onConnected, open, newTabShortcut }: TerminalPanelProps) {
      react.useImperativeHandle(newTabRef, () => warm);
      react.useLayoutEffect(() => { onConnected?.(); }, [onConnected]);
      return react.createElement('div', { className: 'terminal-panel', hidden: !open }, newTabShortcut);
    },
  };
});
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const project = '/work/demo';
const other = '/work/other';
const chat = session({ title: 'Terminal check' });
const composer = () => document.querySelector<HTMLTextAreaElement>('.composer-input')!;
const panel = () => document.querySelector<HTMLElement>('.terminal-panel');
let root: Root;
let host: HTMLElement;
beforeEach(() => {
  localStorage.clear();
  warm.mockClear();
  Object.defineProperty(HTMLElement.prototype, 'scrollIntoView', { value: vi.fn(), configurable: true });
  vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  vi.stubGlobal('requestAnimationFrame', (run: FrameRequestCallback) => { queueMicrotask(() => run(1)); return 1; });
  saveDrafts({ [draftStorageKey(chat.id)]: 'unsent note' });
  invoke.mockReset().mockImplementation(async (name: string) => {
    switch (name) {
      case 'bootstrap': return snapshot({ session: chat, sessions: [chat], workspace_path: project });
      case 'get_home_overview': return { workspace_path: project, sessions: [], projects: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_projects': return [{ path: other, name: 'Other', session_count: 0, updated_at: 22 }];
      case 'open_workspace': return snapshot({ session: null, sessions: [], workspace_path: other });
      case 'list_empty_sessions':
      case 'pending_questions': case 'pending_secret_requests': return [];
      default: throw new Error('Unexpected command ' + name);
    }
  });
  host = document.createElement('div');
  document.body.appendChild(host);
  root = createRoot(host);
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  Reflect.deleteProperty(HTMLElement.prototype, 'scrollIntoView');
  localStorage.clear();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  expect(invoke.mock.calls.filter(([cmd]) => ['send_prompt', 'new_session', 'terminal_write'].includes(cmd))).toEqual([]);
});
async function key(target: EventTarget, init: KeyboardEventInit = {}, altGraph = false) {
  const event = new KeyboardEvent('keydown', {
    key: 't', code: 'KeyT', ctrlKey: true, altKey: true, cancelable: true, bubbles: true, ...init,
  });
  if (altGraph) Object.defineProperty(event, 'getModifierState', { value: (name: string) => name === 'AltGraph' });
  await act(async () => { target.dispatchEvent(event); });
}
it('uses cold open once, creates from a warm panel and skips repeats, IME and AltGr', async () => {
  await act(async () => root.render(createElement(App)));
  await key(composer(), { repeat: true });
  await key(composer(), { isComposing: true });
  await key(composer(), {}, true);
  expect(panel()).toBeNull();
  await key(composer());
  await vi.waitFor(() => expect(panel()).not.toBeNull());
  expect(panel()?.textContent).toBe('Ctrl+Alt+T');
  expect(warm).not.toHaveBeenCalled();
  await key(panel()!);
  await key(panel()!, { repeat: true });
  expect(warm.mock.calls).toEqual([[project]]);
  await key(panel()!, { key: 'j', code: 'KeyJ', altKey: false });
  expect(panel()?.hidden).toBe(true);
  await key(composer());
  expect(panel()?.hidden).toBe(false);
  expect(warm.mock.calls).toEqual([[project], [project]]);
  expect(composer().value).toBe('unsent note');
});
it('honors a custom shortcut and opens another terminal from the command palette', async () => {
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ keymapOverrides: { newTerminal: ['F8'] } }));
  await act(async () => root.render(createElement(App)));
  await key(composer());
  expect(panel()).toBeNull();
  await key(composer(), { key: 'F8', code: 'F8', ctrlKey: false, altKey: false });
  await vi.waitFor(() => expect(panel()?.textContent).toBe('F8'));
  await key(window, { key: 'k', code: 'KeyK', altKey: false, shiftKey: true });
  const input = document.querySelector<HTMLInputElement>('.palette-search-input')!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, 'new terminal');
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
  const command = document.querySelector<HTMLElement>('.palette-command-row[aria-label="New terminal"]')!;
  expect(command.textContent).toContain('F8');
  await act(async () => command.click());
  expect(warm.mock.calls).toEqual([[project]]);
  expect(composer().value).toBe('unsent note');
});

it('requires a fresh terminal command after switching projects with the panel open', async () => {
  await act(async () => root.render(createElement(App)));
  await key(composer());
  await vi.waitFor(() => expect(panel()?.hidden).toBe(false));
  await key(window, { key: 'o', code: 'KeyO', altKey: false, shiftKey: true });
  const row = host.querySelector<HTMLElement>('.palette-project-row[data-path="' + other + '"]')!;
  await act(async () => row.click());
  expect(invoke).toHaveBeenCalledWith('open_workspace', { path: other });
  expect(panel()?.hidden).toBe(true);
  expect(warm).not.toHaveBeenCalled();
  await key(composer());
  expect(panel()?.hidden).toBe(false);
  expect(warm.mock.calls).toEqual([[other]]);
});
