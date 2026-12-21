// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { App } from '../App';
import { hideContextMenu } from '../components/ContextMenu';
import { draftStorageKey, saveDrafts } from '../lib/drafts';
import { PREFS_STORAGE_KEY } from '../lib/preferences';
import { MESSAGE_ID, NOW, session, snapshot, userMessage } from './fixtures';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const here = '/work/demo';
const first = session({ title: 'Local title' });
const second = session({ id: '22222222-2222-4222-8222-222222222222', title: 'Another title' });
const third = session({ id: '33333333-3333-4333-8333-333333333333', title: 'Third title' });
const sessions = [first, second, third];
const tab = (id: string) => document.querySelector<HTMLElement>('[role=tab][data-tab-id="' + id + '"]')!;
const title = (id: string) => tab(id).querySelector<HTMLElement>('[class$="-tab-title"]')!;
const editor = () => document.querySelector<HTMLInputElement>('#rename-title-input');
const composer = () => document.querySelector<HTMLTextAreaElement>('.composer-input')!;
const contextRename = () => document.querySelector<HTMLElement>('[data-menu-item=tab-rename]');
const calls = (command: string) => invoke.mock.calls.filter(([name]) => name === command);
const display = (active: typeof first) => snapshot({
  workspace_path: here, session: active, sessions,
  messages: [userMessage(MESSAGE_ID, 'A private request', NOW, active.id)],
});

let root: Root;
let host: HTMLDivElement;
let resolve: (result: ReturnType<typeof display>) => void;
let deferred: Promise<ReturnType<typeof display>> | undefined;

beforeEach(() => {
  deferred = undefined;
  vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  vi.stubGlobal('requestAnimationFrame', (callback: FrameRequestCallback) => { queueMicrotask(() => callback(1)); return 1; });
  localStorage.clear();
  saveDrafts({ [draftStorageKey(first.id)]: 'Keep this draft' });
  invoke.mockReset().mockImplementation(async (name: string, args?: { sessionId: string; title: string }) => {
    switch (name) {
      case 'bootstrap': return display(first);
      case 'load_session': return deferred ?? display(sessions.find((row) => row.id === args?.sessionId)!);
      case 'rename_session': return display({ ...first, title: args!.title });
      case 'get_home_overview': return { workspace_path: here, sessions: [], projects: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_empty_sessions': case 'list_projects':
      case 'pending_questions': case 'pending_secret_requests': return [];
      default: throw new Error('Unexpected command ' + name);
    }
  });
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
});

afterEach(() => {
  act(() => { hideContextMenu(); root.unmount(); });
  host.remove();
  localStorage.clear();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  for (const name of ['send_prompt', 'new_session', 'delete_session', 'open_session_anywhere', 'generate_session_title']) {
    expect(calls(name)).toEqual([]);
  }
});

async function mount(top = false, keymapOverrides = {}) {
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({
    openTabs: [
      { id: 'a', sessionId: first.id }, { id: 'b', sessionId: second.id },
      { id: 'c', sessionId: third.id }, { id: 'a2', sessionId: first.id },
    ],
    activeTabId: 'a', interfaceLayout: top ? 'top' : 'side', keymapOverrides,
  }));
  await act(async () => root.render(createElement(App)));
}

async function mouse(element: HTMLElement, type: string, detail: number, options: MouseEventInit = {}) {
  const event = new MouseEvent(type, { bubbles: true, cancelable: true, button: 0, detail, ...options });
  // Match the primary mouse pointer used by jsdom's setPointerCapture.
  if (type.startsWith('pointer')) Object.assign(event, { pointerId: 1, isPrimary: true, pointerType: 'mouse' });
  await act(async () => { element.dispatchEvent(event); });
  return event;
}

async function double(id: string, options: MouseEventInit = {}) {
  await act(async () => tab(id).focus());
  await mouse(title(id), 'click', 1, options);
  await mouse(title(id), 'click', 2, options);
  expect((await mouse(title(id), 'dblclick', 2, options)).defaultPrevented).toBe(true);
}

async function key(target: EventTarget, key: string, extra: KeyboardEventInit = {}) {
  const event = new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key, ...extra });
  await act(async () => { target.dispatchEvent(event); });
}

describe('direct tab rename', () => {
  it.each([false, true])('reuses the guarded editor, preserving duplicate identity, transcript and draft (top=%s)', async (top) => {
    await mount(top);
    await double('a2');
    expect(editor()?.value).toBe(first.title);
    expect(document.activeElement).toBe(editor());
    expect(calls('load_session')).toEqual([]);
    expect(calls('rename_session')).toEqual([]);
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(editor(), 'Reviewed title');
      editor()!.dispatchEvent(new Event('input', { bubbles: true }));
    });
    await act(async () => { editor()!.form!.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true })); });
    expect(calls('rename_session')).toEqual([['rename_session', {
      title: 'Reviewed title', expected: { workspace: here, session_id: first.id, title: first.title },
    }]]);
    expect(editor()).toBeNull();
    expect(tab('a2').getAttribute('aria-selected')).toBe('true');
    expect(title('a2').textContent).toBe('Reviewed title');
    expect(title('a').textContent).toBe('Reviewed title');
    expect(composer().value).toBe('Keep this draft');
    expect(host.textContent).toContain('A private request');
  });

  it.each([false, true])('waits for one in-flight selection and never submits on double click (top=%s)', async (top) => {
    await mount(top);
    deferred = new Promise((done) => { resolve = done; });
    await double('b');
    expect(editor()).toBeNull();
    expect(calls('load_session')).toEqual([['load_session', { sessionId: second.id }]]);
    await act(async () => resolve(display(second)));
    expect(editor()?.value).toBe(second.title);
    await key(editor()!, 'Escape');
    expect(editor()).toBeNull();
    expect(calls('rename_session')).toEqual([]);
    expect(calls('load_session')).toHaveLength(1);
    deferred = undefined;
    await mouse(tab('a'), 'click', 1);
    expect(calls('load_session').at(-1)).toEqual(['load_session', { sessionId: first.id }]);
    expect(composer().value).toBe('Keep this draft');
  });

  it.each(['title', 'created', 'worker', 'escape', 'focus', 'blur', 'input', 'running', 'unmount'])(
    'rejects a late rename after %s without a second activation', async (kind) => {
      await mount();
      deferred = new Promise((done) => { resolve = done; });
      await double('b');
      const outside = document.createElement('input');
      host.after(outside);
      try {
        if (kind === 'escape') await key(window, 'Escape');
        if (kind === 'focus') outside.focus();
        if (kind === 'blur') await act(async () => { window.dispatchEvent(new Event('blur')); });
        if (kind === 'input') outside.dispatchEvent(new Event('input', { bubbles: true }));
        if (kind === 'unmount') await act(async () => root.render(null));
        const result = display({
          ...second,
          title: kind === 'title' ? 'Newer title' : second.title,
          created_at: second.created_at + (kind === 'created' ? 1 : 0),
          parent_id: kind === 'worker' ? first.id : null,
        });
        if (kind === 'running') {
          result.busy = true;
          result.running_session_id = second.id;
          result.running_session_ids = [second.id];
        }
        await act(async () => resolve(result));
        expect(editor()).toBeNull();
        if (kind === 'focus') expect(document.activeElement).toBe(outside);
        expect(calls('load_session')).toHaveLength(1);
        expect(calls('rename_session')).toEqual([]);
      } finally {
        outside.remove();
      }
    });

  it('respects modified selection, close controls, inert surfaces and unmatched double-clicks', async () => {
    await mount();
    await double('b', { ctrlKey: true });
    expect(editor()).toBeNull();
    expect(calls('load_session')).toEqual([]);
    await mouse(tab('a'), 'dblclick', 2);
    expect(editor()).toBeNull();
    const overlay = document.createElement('div');
    overlay.setAttribute('aria-modal', 'true');
    document.body.append(overlay);
    try { await double('c'); } finally { overlay.remove(); }
    expect(calls('load_session')).toEqual([]);
    await mouse(tab('b').querySelector('button')!, 'click', 1);
    expect(tab('b')).toBeNull();
    await mouse(tab('c').querySelector('button')!, 'click', 2);
    await mouse(tab('c').querySelector('button')!, 'dblclick', 2);
    expect(tab('c')).toBeTruthy();
    expect(editor()).toBeNull();
  });

  it('rejects the trailing double click of a drag and preserves the native rename shortcut', async () => {
    await mount();
    const strip = tab('a').parentElement!;
    strip.getBoundingClientRect = () => new DOMRect(0, 0, 400, 28);
    for (const row of Array.from(strip.children)) {
      row.getBoundingClientRect = () => new DOMRect(Array.from(strip.children).indexOf(row) * 100, 0, 100, 28);
    }
    await act(async () => tab('a').focus());
    await mouse(tab('a'), 'click', 1);
    await mouse(tab('a'), 'pointerdown', 0, { buttons: 1, clientX: 25, clientY: 14 });
    await mouse(strip, 'pointermove', 0, { buttons: 1, clientX: 285, clientY: 14 });
    expect(tab('c').dataset.tabDrop).toBe('after');
    await mouse(strip, 'pointerup', 0, { clientX: 285, clientY: 14 });
    await mouse(tab('a'), 'click', 2);
    await mouse(tab('a'), 'dblclick', 2);
    expect(editor()).toBeNull();
    expect(calls('load_session')).toEqual([]);
    await key(tab('a'), 'F2', { code: 'F2' });
    expect(editor()).toBeNull();
    await key(tab('a'), 'r', { code: 'KeyR', ctrlKey: true });
    expect(editor()?.value).toBe(first.title);
    expect(calls('rename_session')).toEqual([]);
  });

  it('exposes Shift+F10 without taking over F2 and honors a rebound rename command', async () => {
    await mount(true, { renameSession: ['F2'] });
    await key(tab('a'), 'F10', { shiftKey: true });
    expect(contextRename()?.textContent).toContain('F2');
    await mouse(contextRename()!, 'click', 0);
    expect(editor()?.value).toBe(first.title);
    await key(editor()!, 'Escape');
    await key(tab('a'), 'F2', { code: 'F2' });
    expect(editor()?.value).toBe(first.title);
    await key(editor()!, 'Escape');
    expect(calls('rename_session')).toEqual([]);
  });
});
