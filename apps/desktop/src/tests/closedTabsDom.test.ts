// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import { PREFS_STORAGE_KEY } from '../lib/preferences';
import { draftStorageKey, loadDrafts } from '../lib/drafts';
import { SESSION_STATE_STORAGE_KEY } from '../lib/sessionState';
import { session, snapshot } from './fixtures';

const bridge = vi.hoisted(() => ({
  invoke: async (_name: string, _args?: unknown): Promise<unknown> => undefined,
  open: vi.fn(),
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: (name: string, args?: unknown) => bridge.invoke(name, args) }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const main = session({ title: 'Current conversation' });
const other = session({ id: '10000000-1000-4000-8000-100000000002', title: 'Other project work' });
const local = session({ id: '10000000-1000-4000-8000-100000000003', title: 'Local changes' });
const worker = session({ id: '10000000-1000-4000-8000-100000000004', parent_id: main.id, title: 'Worker detail' });
const hidden = session({ id: '10000000-1000-4000-8000-100000000005', title: 'Hidden' });
const recent = session({ id: '10000000-1000-4000-8000-100000000006', title: 'Older work' });
const archived = session({ id: '10000000-1000-4000-8000-100000000007', title: 'Archived' });
const workspace = '/work/demo';
const remote = '/private/classified/workspace-two';
const displayed = (id: string) => {
  const sessions = id === other.id ? [other] : [main, local, hidden, archived, worker, recent];
  return snapshot({
    workspace_path: id === other.id ? remote : workspace,
    session: sessions.find((row) => row.id === id), sessions,
  });
};
const originalScroll = Element.prototype.scrollIntoView;
let root: Root;
let container: HTMLDivElement;
let requests: string[];

beforeEach(() => {
  requests = [];
  Element.prototype.scrollIntoView = vi.fn();
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  localStorage.clear();
  localStorage.setItem(SESSION_STATE_STORAGE_KEY, JSON.stringify({ hidden: [hidden.id], archived: [archived.id] }));
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
    openTabs: [
      { id: 'local-1', sessionId: local.id }, { id: 'local-2', sessionId: local.id },
      { id: 'other', sessionId: other.id }, { id: 'worker', sessionId: worker.id },
      { id: 'root', sessionId: main.id },
    ],
    activeTabId: 'root',
  }));
  bridge.open.mockReset().mockImplementation(displayed);
  bridge.invoke = async (name, args) => {
    requests.push(name);
    switch (name) {
      case 'bootstrap': return displayed(main.id);
      case 'open_session_anywhere': return bridge.open((args as { sessionId: string }).sessionId);
      case 'get_home_overview': return {
        workspace_path: workspace, projects: [],
        sessions: [{ ...other, workspace_path: remote }, { ...main, workspace_path: workspace }],
      };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_empty_sessions':
      case 'list_projects':
      case 'pending_questions':
      case 'pending_secret_requests': return [];
      default: throw new Error('Unexpected fixture request');
    }
  };
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});
afterEach(() => {
  act(() => root.unmount());
  expect(requests).not.toContain('send_prompt');
  expect(requests).not.toContain('new_session');
  expect(requests).not.toContain('search_workspace_files');
  container.remove();
  Element.prototype.scrollIntoView = originalScroll;
  localStorage.clear();
  vi.unstubAllGlobals();
});

const mount = () => act(async () => root.render(createElement(App)));
const get = (css: string) => container.querySelector<HTMLElement>(css)!;
const panel = () => get('.palette-panel');
const query = () => get('.palette-search-input');
const tab = (id: string) => get('[role=tab][data-tab-id="' + id + '"]');
const closed = () => [...container.querySelectorAll<HTMLElement>('.palette-closed-row')];
const control = { ctrlKey: true, code: 'KeyH' };
const click = (target: HTMLElement) => act(async () => target.click());
const history = () => key('h', window, control);
const close = (id: string) => act(async () => {
  tab(id).dispatchEvent(new MouseEvent('auxclick', { bubbles: true, button: 1 }));
});
async function key(key: string, target: EventTarget = window, extra: KeyboardEventInit = {}) {
  const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...extra });
  await act(async () => { target.dispatchEvent(event); });
  return event;
}
async function type(field: HTMLElement, text: string) {
  const prototype = field instanceof HTMLInputElement ? HTMLInputElement.prototype : HTMLTextAreaElement.prototype;
  await act(async () => {
    Object.getOwnPropertyDescriptor(prototype, 'value')!.set!.call(field, text);
    field.dispatchEvent(new Event('input', { bubbles: true }));
  });
}

it('keeps duplicate identity and restores only the selected record using arrow keys and Enter', async () => {
  await mount();
  await close('local-1');
  await close('local-2');
  await close('worker');
  await history();
  expect(panel().getAttribute('aria-label')).toBe('Recently closed tabs');
  expect(document.activeElement === query()).toBe(true);
  expect(query().getAttribute('aria-controls')).toBe(get('.palette-panel [role=listbox]').id);
  expect(closed()).toHaveLength(2);
  expect(closed()[0]?.getAttribute('aria-description')).toContain('Closed tab 1');
  expect(query().getAttribute('aria-activedescendant')).toBe(closed()[0]?.id);
  expect(panel().textContent).not.toMatch(/Hidden|Archived|Worker detail|Other project work/);
  await type(query(), 'LOCAL CHANGES');
  await key('ArrowDown', query());
  expect(query().getAttribute('aria-activedescendant')).toBe(closed()[1]?.id);
  await key('Enter', query(), { repeat: true });
  expect(bridge.open).not.toHaveBeenCalled();
  await key('Enter', query());
  expect(bridge.open).toHaveBeenCalledExactlyOnceWith(local.id);
  expect(tab('local-1').getAttribute('aria-selected')).toBe('true');
  expect(tab('local-2')).toBeNull();
  await history();
  expect(closed()).toHaveLength(1);
  await click(closed()[0]!);
  expect(tab('local-2').getAttribute('aria-selected')).toBe('true');
  expect(tab('local-1')).not.toBeNull();
  expect(bridge.open).toHaveBeenCalledTimes(1);
});

it('preserves a cross-project retry and the current draft without exposing the workspace path', async () => {
  await mount();
  await type(get('.composer-input'), 'Keep my draft');
  await close('other');
  await history();
  await type(query(), 'workspace-two');
  expect(closed()[0]?.textContent).toContain('Other project work');
  expect(panel().outerHTML).not.toContain('/private/classified');
  bridge.open.mockRejectedValueOnce(new Error('unavailable'));
  await click(closed()[0]!);
  expect(tab('root').getAttribute('aria-selected')).toBe('true');
  expect(tab('other')).toBeNull();
  expect((get('.composer-input') as HTMLTextAreaElement).value).toBe('Keep my draft');
  await history();
  await key('Enter', query());
  expect(bridge.open.mock.calls).toEqual([[other.id], [other.id]]);
  expect(tab('other').getAttribute('aria-selected')).toBe('true');
  expect(loadDrafts()[draftStorageKey(main.id)]).toBe('Keep my draft');
  expect((get('.composer-input') as HTMLTextAreaElement).value).toBe('');
});

it('reaches recent chats from the command palette, with no simultaneous file search', async () => {
  await mount();
  await key('k', window, { ctrlKey: true, code: 'KeyK' });
  await type(query(), '>tab.closedSearch');
  await key('Enter', query());
  expect(panel().getAttribute('aria-label')).toBe('Recently closed tabs');
  expect(closed()).toHaveLength(0);
  expect(get('.palette-recent-row').textContent).toContain('Older work');
  await click(get('.palette-recent-row'));
  expect(bridge.open).toHaveBeenCalledExactlyOnceWith(recent.id);
});

it('respects text editing, terminal ownership, repeat and cancellation on New session', async () => {
  await mount();
  expect((await key('h', get('.composer-input'), control)).defaultPrevented).toBe(false);
  const terminal = document.createElement('div');
  terminal.className = 'terminal-panel';
  container.appendChild(terminal);
  await key('h', terminal, control);
  terminal.remove();
  await key('h', window, { ...control, repeat: true });
  await key('h', window, { ...control, isComposing: true });
  expect(panel()).toBeNull();
  const plus = get('.new-session-item');
  await act(async () => { plus.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true })); });
  expect(panel().getAttribute('aria-label')).toBe('Recently closed tabs');
  const frames: FrameRequestCallback[] = [];
  vi.stubGlobal('requestAnimationFrame', (callback: FrameRequestCallback) => frames.push(callback));
  await key('Escape', query());
  await act(async () => { frames.splice(0).forEach((frame) => frame(100)); });
  expect(panel()).toBeNull();
  expect(document.activeElement === plus).toBe(true);
  expect(bridge.open).not.toHaveBeenCalled();
});

it('blocks switching away with local-only files while leaving the prompt intact', async () => {
  await mount();
  await close('other');
  const field = get('.composer-input');
  await type(field, 'Inspect later');
  const bytes = '%PDF-1.4\n%%EOF';
  vi.stubGlobal('FileReader', class {
    result = 'data:application/pdf;base64,' + btoa(bytes);
    onload?: () => void;
    readAsDataURL() { queueMicrotask(() => this.onload?.()); }
  });
  await act(async () => {
    const event = new Event('paste', { bubbles: true, cancelable: true });
    const file = new File([bytes], 'fixture.pdf', { type: 'application/pdf' });
    Object.defineProperty(event, 'clipboardData', { value: { files: [file] } });
    field.dispatchEvent(event);
  });
  expect(get('.composer-attachment')).not.toBeNull();
  await history();
  expect(closed()[0]?.getAttribute('aria-disabled')).toBe('true');
  expect(closed()[0]?.textContent).toContain('staged context');
  await click(closed()[0]!);
  await key('Enter', query());
  await key('Escape', query());
  expect(bridge.open).not.toHaveBeenCalled();
  expect((field as HTMLTextAreaElement).value).toBe('Inspect later');
  expect(get('.composer-attachment')).not.toBeNull();
});
