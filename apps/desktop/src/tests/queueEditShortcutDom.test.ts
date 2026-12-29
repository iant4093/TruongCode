// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { AsideTarget } from '../contract';
import { setFieldValue } from '../lib/fieldEdit';
import { enqueuePrompt, loadQueueStore, queueForSession, queueStorageKey, saveQueueStore } from '../lib/followups';
import { PREFS_STORAGE_KEY } from '../lib/preferences';
import { session, snapshot, SESSION_ID } from './fixtures';

const bridge = vi.hoisted(() => ({ invoke: vi.fn() }));
// The normal startup read is separate from every queue action.
const readGoal = vi.hoisted(() => vi.fn(async (owner: AsideTarget) => ({
  session_id: owner.chat.session_id, created_at: owner.created_at,
  workspace: owner.chat.workspace, active_turn: null, goal: null,
})));
vi.mock('../contract', async original => ({ ...await original<typeof import('../contract')>(), readGoal }));
vi.mock('@tauri-apps/api/core', () => bridge);
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));

let host: HTMLElement;
let root: Root;
const originalScroll = Element.prototype.scrollIntoView;
const get = (selector: string) => host.querySelector<HTMLElement>(selector)!;
const prompt = () => get('.composer-input') as HTMLTextAreaElement;
const editor = () => get('.followup-queue-edit-input') as HTMLTextAreaElement;
const queued = () => queueForSession(loadQueueStore(), SESSION_ID);
const hint = () => prompt().title.includes('edits the first queued prompt');
const target = { kind: 'chat' as const, sessionId: SESSION_ID, createdAt: session().created_at, workspace: '/work/demo' };

async function press(key: string, init: KeyboardEventInit) {
  const event = new KeyboardEvent('keydown', { key, code: key, bubbles: true, cancelable: true, ...init });
  await act(async () => { prompt().dispatchEvent(event); });
  return event.defaultPrevented;
}
const shortcut = (init: KeyboardEventInit = {}) => press('ArrowUp', { ctrlKey: true, ...init });
const type = (value: string) => act(async () => {
  prompt().focus();
  setFieldValue(prompt(), value, value.length);
});
async function queue(text: string) {
  await type(text);
  await press('Enter', { altKey: true });
  expect(prompt().value).toBe('');
}

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  Element.prototype.scrollIntoView = vi.fn();
  localStorage.clear();
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
});

async function mount(busy = true) {
  bridge.invoke.mockReset().mockImplementation(async name => {
    switch (name) {
      case 'bootstrap': return snapshot({ busy, running_session_id: busy ? SESSION_ID : null,
        running_session_ids: busy ? [SESSION_ID] : [] });
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'get_home_overview': return { workspace_path: target.workspace, sessions: [], projects: [] };
      case 'list_empty_sessions':
      case 'list_projects':
      case 'pending_questions':
      case 'pending_secret_requests': return [];
      default: throw new Error('Unexpected host operation');
    }
  });
  await act(async () => root.render(createElement(App)));
  await act(async () => prompt().focus());
  expect(readGoal).toHaveBeenCalled();
  readGoal.mockClear();
}

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  Element.prototype.scrollIntoView = originalScroll;
  localStorage.clear();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  expect(readGoal).not.toHaveBeenCalled();
  expect(bridge.invoke.mock.calls.filter(([name]) => /^(send_|steer_|read_|queue_)/.test(name))).toEqual([]);
});

it('opens the first busy row in the existing editor and changes only that row on Save', async () => {
  await mount();
  await queue('Inspect 🐈');
  await queue('Other');
  expect(hint()).toBe(true);
  expect(prompt().getAttribute('aria-keyshortcuts')).toContain('Control+ArrowUp');
  expect(await shortcut()).toBe(true);
  expect(document.activeElement).toBe(editor());
  expect(editor().value).toBe('Inspect 🐈');
  expect(hint()).toBe(false);
  expect(queued().map(row => row.text)).toEqual(['Inspect 🐈', 'Other']);
  await act(async () => setFieldValue(editor(), 'New question', 12));
  await act(async () => get('.followup-queue-edit-save').click());
  expect(editor()).toBeNull();
  expect(prompt().value).toBe('');
  expect(queued().map(row => row.text)).toEqual(['New question', 'Other']);
});

it('can edit a verified idle restored queue, leaving its storage unchanged on Cancel', async () => {
  const store = enqueuePrompt({}, SESSION_ID, 'Still waiting', { target }).store;
  expect(saveQueueStore(store)).toBe(true);
  await mount(false);
  const before = queued();
  expect(await shortcut()).toBe(true);
  expect(editor().value).toBe('Still waiting');
  await act(async () => get('.followup-queue-edit-cancel').click());
  expect(queued()).toEqual(before);
  expect(prompt().value).toBe('');
});

it('leaves native draft, selection, completion and composition gestures alone', async () => {
  await mount();
  await queue('Existing prompt');
  await type('ordinary draft');
  prompt().setSelectionRange(2, 8, 'backward');
  expect(hint()).toBe(false);
  expect(await shortcut()).toBe(false);
  expect([prompt().value, prompt().selectionStart, prompt().selectionEnd]).toEqual(['ordinary draft', 2, 8]);
  await type('@');
  await shortcut();
  expect(editor()).toBeNull();
  await type('');
  for (const options of [{ isComposing: true }, { repeat: true }, { keyCode: 229 }, { metaKey: true },
    { shiftKey: true }, { ctrlKey: false, metaKey: true }]) {
    await shortcut(options);
    expect(editor()).toBeNull();
  }
  await act(async () => { prompt().blur(); });
  expect(await shortcut()).toBe(false);
  expect(editor()).toBeNull();
});

it('never skips a protected first row or reads an edit into another visible prompt', async () => {
  await mount();
  await queue('password=sample');
  await queue('Other prompt');
  expect(hint()).toBe(false);
  expect(await shortcut()).toBe(false);
  expect(editor()).toBeNull();
  expect(queued().map(row => row.text)).toEqual(['password=sample', 'Other prompt']);
});

it.each(['lifted', 'hidden', 'clipped', 'changed', 'reordered on disk'])(
  'does not edit a %s first prompt even before React repaints', async kind => {
    await mount();
    await queue('First');
    await queue('Second');
    const list = get('.followup-queue-list');
    const label = get('[data-queue-text]');
    expect(hint()).toBe(true);
    if (kind === 'hidden') list.hidden = true;
    if (kind === 'lifted') list.firstElementChild!.setAttribute('data-queue-lifted', '');
    if (kind === 'changed') label.title = 'Replacement';
    if (kind === 'clipped') {
      list.getBoundingClientRect = () => new DOMRect(0, 100, 400, 120);
      label.getBoundingClientRect = () => new DOMRect(5, 80, 300, 38);
    }
    if (kind === 'reordered on disk') {
      expect(saveQueueStore({ [queueStorageKey(SESSION_ID)]: [...queued()].reverse() })).toBe(true);
    }
    const before = queued();
    expect(await shortcut()).toBe(false);
    expect(editor()).toBeNull();
    expect(queued()).toEqual(before);
    expect(prompt().value).toBe('');
  });

it('keeps an explicit keybinding in control of its stroke', async () => {
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ keymapOverrides: { commandPalette: ['Mod+ArrowUp'] } }));
  await mount();
  await queue('First');
  expect(hint()).toBe(false);
  await shortcut();
  expect(editor()).toBeNull();
  expect(queued()).toHaveLength(1);
});
