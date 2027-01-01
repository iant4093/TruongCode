// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import {
  DRAFTS_STORAGE_KEY, MAX_RETAINED_DRAFTS, draftStorageKey, loadDraftState, publishDraftTransfer,
  rebindSavedDraft, saveDrafts, saveNamedDraft, type DraftOwner,
} from '../lib/drafts';
import { defaultPreferences, savePreferences } from '../lib/preferences';
import * as revisions from '../lib/reviewCommentRevision';
import { parseSessionState, saveSessionState } from '../lib/sessionState';
import { SESSION_ID, SESSION_ID_2, session, snapshot } from './fixtures';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));

const id = SESSION_ID;
const key = draftStorageKey(id);
const text = 'Original question\nKeep all of this.';
const original: DraftOwner = { kind: 'chat', workspace: '/work/original', createdAt: 71, sessionId: id };
const replacement: DraftOwner = { ...original, createdAt: 83 };
const moved: DraftOwner = { ...replacement, workspace: '/work/next' };
const draft = { owner: original, text };
const peer = { [draftStorageKey(SESSION_ID_2)]: 'Peer text' };
const hostRow = (owner: DraftOwner) => ({ id, workspace_path: owner.workspace, created_at: owner.createdAt });
const archives = vi.fn();
const lookup = vi.fn();
const scroll = Element.prototype.scrollIntoView;
let root: Root;
let container: HTMLDivElement;
let chat: DraftOwner;

const wire = () => localStorage.getItem(DRAFTS_STORAGE_KEY);
const editor = () => container.querySelector<HTMLTextAreaElement>('.composer-input')!;
const locked = () => editor().readOnly || editor().disabled;
const summary = () => container.querySelector<HTMLElement>('.retained-drafts summary')!;
const preview = () => container.querySelector<HTMLElement>('[aria-label="Saved draft"]');
const button = (label: string) => Array.from(container.querySelectorAll<HTMLButtonElement>('.retained-drafts button'))
  .find(node => node.textContent === label)!;
const keep = () => button('Keep saved text and start blank');
const restore = () => button('Restore draft');
const click = (element: HTMLElement) => act(async () => { element.focus(); element.click(); });
const open = () => click(summary());
const edit = (value: string) => act(async () => {
  const field = editor();
  field.focus();
  Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(field, value);
  field.dispatchEvent(new Event('input', { bubbles: true }));
});
const mount = async (owner = replacement) => {
  chat = owner;
  await act(async () => root.render(createElement(App)));
};
const restart = async (owner: DraftOwner) => {
  act(() => root.unmount());
  root = createRoot(container);
  await mount(owner);
};

beforeEach(() => {
  localStorage.clear();
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  Element.prototype.scrollIntoView = vi.fn();
  container = document.body.appendChild(document.createElement('div'));
  root = createRoot(container);
  archives.mockReset().mockResolvedValue({});
  lookup.mockReset().mockImplementation(async () => [hostRow(chat)]);
  invoke.mockReset().mockImplementation(async (command, args) => {
    const row = session({ id, parent_id: null, created_at: chat.createdAt });
    switch (command) {
      case 'bootstrap': return snapshot({ workspace_path: chat.workspace, session: row, sessions: [row] });
      case 'get_home_overview': return { workspace_path: chat.workspace, projects: [], sessions: [] };
      case 'get_session_archives': return archives();
      case 'closed_chat_owners': return lookup(args);
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_projects': case 'list_empty_sessions': case 'pending_questions': case 'pending_secret_requests':
        return [];
      default: throw new Error('Unexpected request ' + command);
    }
  });
  expect(savePreferences({ ...defaultPreferences(), interfaceLayout: 'inbox', inboxNeedsAttentionOnly: false })).toBe(true);
  expect(saveDrafts(peer)).toBe(true);
  expect(saveNamedDraft(id, '', text, peer, localStorage, original)).toBe(true);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  Element.prototype.scrollIntoView = scroll;
  expect(invoke.mock.calls.filter(([cmd]) => /^(send_|steer_|copy_|write_|delete_|reply_|move_session)/.test(cmd))).toEqual([]);
  expect(loadDraftState().drafts[draftStorageKey(SESSION_ID_2)]).toBe('Peer text');
  localStorage.clear();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it('starts a blank replacement without moving its old text, then restores only on explicit return', async () => {
  const before = wire();
  await mount();
  expect(locked()).toBe(true);
  expect(keep()).toBeUndefined();
  expect(container.textContent).not.toContain(text);
  await open();
  expect(preview()?.textContent).toBe(text);
  expect(keep().disabled).toBe(false);
  expect(wire()).toBe(before);
  await click(keep());
  expect(lookup).toHaveBeenCalledWith({ sessionIds: [id] });
  expect(locked()).toBe(false);
  expect(editor().value).toBe('');
  expect(preview()).toBeNull();
  expect(loadDraftState()).toEqual({ drafts: peer, owners: new Map(), retained: [draft] });
  await edit('New question');
  await restart(replacement);
  expect(editor().value).toBe('New question');
  expect(loadDraftState().owners.get(id)).toEqual(replacement);
  await open();
  expect(preview()?.textContent).toBe(text);
  expect(restore()).toBeUndefined();
  await edit('');
  await restart(original);
  expect(editor().value).toBe('');
  expect(preview()).toBeNull();
  await open();
  await click(restore());
  expect(editor().value).toBe(text);
  expect(summary()).toBeNull();
  expect(loadDraftState()).toEqual({ drafts: { ...peer, [key]: text }, owners: new Map([[id, original]]) });
});


it('keeps independent revisions through repeated moves and picks the original match for explicit restore', async () => {
  await mount();
  await open();
  await click(keep());
  await edit('Second question');
  await restart(moved);
  expect(locked()).toBe(true);
  await open();
  expect(preview()?.textContent).toBe('Second question');
  await click(button('Next'));
  expect(preview()?.textContent).toBe(text);
  expect(keep()).toBeUndefined();
  await click(button('Previous'));
  await click(keep());
  const second = { owner: replacement, text: 'Second question' };
  expect(loadDraftState().retained).toEqual([draft, second]);
  await restart(replacement);
  expect(editor().value).toBe('');
  await open();
  expect(preview()?.textContent).toBe(second.text);
  await click(restore());
  expect(editor().value).toBe(second.text);
  expect(loadDraftState().retained).toEqual([draft]);
  await open();
  expect(preview()?.textContent).toBe(text);
  expect(restore()).toBeUndefined();
});

it('leaves a live draft unchanged and disables restore until the composer is empty', async () => {
  await mount();
  await open();
  await click(keep());
  await restart(original);
  await edit('Newer words');
  await open();
  expect(restore().disabled).toBe(true);
  expect(editor().value).toBe('Newer words');
  expect(loadDraftState().retained).toEqual([draft]);
  await edit('');
  expect(preview()).toBeNull();
  await open();
  expect(restore().disabled).toBe(false);
});

it.each(['missing', 'moved', 'replaced', 'duplicate', 'refused', 'quota', 'full', 'changed bytes', 'same bytes',
  'native archive', 'invalid archive'])(
  'keeps the original locked after a %s review', async cause => {
    if (cause === 'full') {
      for (let i = 0; i < MAX_RETAINED_DRAFTS; i++) {
        const owner = { ...original, sessionId: 'other-' + i };
        const chat = { ...owner, createdAt: i + 1 };
        expect(saveNamedDraft(owner.sessionId, '', text, {}, localStorage, owner)).toBe(true);
        expect(publishDraftTransfer({ kind: 'keep', chat, draft: { owner, text } }, localStorage)).toBeTruthy();
      }
    }
    await mount();
    await open();
    if (cause === 'native archive') archives.mockResolvedValue({ [id]: true });
    if (cause === 'invalid archive') archives.mockResolvedValue({ [id]: 'false' });
    if (cause === 'missing') lookup.mockResolvedValue([]);
    if (cause === 'moved') lookup.mockResolvedValue([hostRow(moved)]);
    if (cause === 'replaced') lookup.mockResolvedValue([hostRow(original)]);
    if (cause === 'duplicate') lookup.mockResolvedValue([hostRow(replacement), hostRow(original)]);
    if (cause === 'refused') lookup.mockRejectedValue(new Error('Do not expose this error'));
    if (cause === 'quota') {
      const save = Storage.prototype.setItem;
      vi.spyOn(Storage.prototype, 'setItem').mockImplementation(function (this: Storage, name, value) {
        if (name === DRAFTS_STORAGE_KEY) throw new Error('Do not expose this error');
        save.call(this, name, value);
      });
    }
    if (cause === 'same bytes') {
      expect(rebindSavedDraft(original, { ...original, workspace: '/different' }, text)).toBe(true);
    }
    if (cause === 'changed bytes') {
      expect(saveNamedDraft(id, text, 'Peer change', {}, localStorage, original)).toBe(true);
    }
    const before = wire();
    await click(keep());
    expect(wire()).toBe(before);
    expect(locked()).toBe(true);
    expect(editor().value).toBe('');
    expect(preview()?.textContent).toBe(text);
    expect(container.querySelector('.retained-drafts [role="alert"]')).not.toBeNull();
    if (cause === 'full') expect(container.textContent).toContain('All saved draft slots are in use');
    expect(container.textContent).not.toContain('Do not expose');
  },
);

it.each(['blur', 'focus', 'pagehide', 'visibility', 'escape', 'draft', 'archived', 'hidden', 'remount'])(
  'retires a pending host lookup on %s without writing or revealing text', async reason => {
    await mount();
    await open();
    let release!: () => void;
    lookup.mockReturnValueOnce(new Promise(resolve => { release = () => resolve([hostRow(replacement)]); }));
    const initial = wire();
    await click(keep());
    expect(button('Checking draft…').disabled).toBe(true);
    if (reason === 'remount') await restart(replacement);
    else await act(async () => {
      if (reason === 'visibility') document.dispatchEvent(new Event('visibilitychange'));
      else if (reason === 'escape') preview()!.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
      else if (reason === 'focus') editor().focus();
      else if (reason === 'draft') window.dispatchEvent(new StorageEvent('storage', { key: DRAFTS_STORAGE_KEY }));
      else if (reason === 'archived' || reason === 'hidden') {
        expect(saveSessionState(parseSessionState({ [reason]: [id] }))).toBe(true);
        window.dispatchEvent(new StorageEvent('storage', { key: 'truongcode.sessions.v1' }));
      } else window.dispatchEvent(new Event(reason));
    });
    await act(async () => release());
    expect(wire()).toBe(initial);
    expect(locked()).toBe(true);
    expect(preview()).toBeNull();
    expect(container.textContent).not.toContain(text);
  },
);

it.each(['keep', 'restore'])('reverses an interrupted %s after publication before unlocking', async action => {
  if (action === 'restore') {
    expect(publishDraftTransfer({ kind: 'keep', chat: replacement, draft }, localStorage)).toBeTruthy();
  }
  await mount(action === 'keep' ? replacement : original);
  await open();
  const before = loadDraftState();
  let release!: () => void;
  let revision: string | undefined;
  const held = new Promise<void>(resolve => { release = resolve; });
  vi.stubGlobal('indexedDB', {});
  vi.spyOn(revisions, 'withReviewRevision').mockImplementation(async (_signal, run, scope) => {
    expect(scope).toBe('draft');
    run({ observed: revision, advance: value => { revision = value; } });
    await held;
  });
  await click(action === 'keep' ? keep() : restore());
  expect(loadDraftState()).not.toEqual(before);
  expect(editor().value).toBe('');
  await act(async () => { window.dispatchEvent(new Event('blur')); release(); });
  expect(loadDraftState()).toEqual(before);
  expect(preview()).toBeNull();
  expect(editor().value).toBe('');
  expect(locked()).toBe(action === 'keep');
});

it('keeps pointer focus on a control until WebKit delivers its click', async () => {
  await mount();
  await open();
  const button = keep();
  const down = new MouseEvent('mousedown', { button: 0, cancelable: true, bubbles: true });
  await act(async () => { button.dispatchEvent(down); });
  expect(down.defaultPrevented).toBe(true);
  expect(document.activeElement).toBe(button);
  expect(preview()?.textContent).toBe(text);
  expect(locked()).toBe(true);
  await act(async () => button.click());
  expect(locked()).toBe(false);
  expect(loadDraftState().retained).toEqual([draft]);
});

it('does not grant a transfer on a held or composing key, or after displayed bytes changed', async () => {
  await mount();
  await open();
  for (const extra of [{ repeat: true }, { isComposing: true }, { ctrlKey: true }]) {
    const keydown = new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true, ...extra });
    keep().dispatchEvent(keydown);
    expect(keydown.defaultPrevented).toBe(true);
  }
  const before = wire();
  lookup.mockClear();
  preview()!.textContent = 'Different';
  await click(keep());
  expect(lookup).not.toHaveBeenCalled();
  expect(wire()).toBe(before);
  expect(locked()).toBe(true);
});
