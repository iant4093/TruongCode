// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { SettingsSearch } from '../components/SettingsSearch';
import { App } from '../App';
import {
  DRAFTS_STORAGE_KEY, MAX_DRAFT_ENTRIES, draftRecord, draftStorageKey, loadDraftState, type DraftOwner,
} from '../lib/drafts';
import { PREFS_STORAGE_KEY } from '../lib/preferences';
import * as revisions from '../lib/reviewCommentRevision';
import { paletteSettings, searchSettings, settingsTarget } from '../lib/settingsSearch';
import { SESSION_ID, session, snapshot } from './fixtures';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));

const owner: DraftOwner = { kind: 'chat', workspace: '/private/orphan', sessionId: 'removed-chat', createdAt: 1730200000001 };
const first = { owner, text: 'Original note\nKeep all blank lines.\n\n' };
const second = { owner, text: 'Second version' };
const other = { owner: { ...owner, workspace: 'C:\\Work\\disconnected', createdAt: owner.createdAt + 99 }, text: 'Another project' };
const active = { [draftStorageKey(SESSION_ID)]: 'Active text' };
const initial = JSON.stringify({
  version: 1, drafts: active, retained: [first, other], retainedVersions: [{ index: 1, draft: second }],
});
const originalScroll = Element.prototype.scrollIntoView;
let root: Root;
let container: HTMLDivElement;
const wire = () => localStorage.getItem(DRAFTS_STORAGE_KEY);
const row = () => container.querySelector<HTMLElement>('.settings-kept-drafts')!;
const preview = () => row()?.querySelector<HTMLElement>('[aria-label="Kept draft text"]');
const button = (label: string) => Array.from(row().querySelectorAll('button')).find(node => node.textContent === label)!;
const click = (control: HTMLElement) => act(async () => { control.focus(); control.click(); });
const show = () => click(button('Review kept drafts'));
const ask = () => click(button('Remove this copy…'));
const remove = () => click(button('Remove kept draft'));
const storage = (key: string | null) => act(async () => {
  window.dispatchEvent(new StorageEvent('storage', { key }));
});
const keydown = (target: HTMLElement, key: string, extra?: KeyboardEventInit) => {
  const event = new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key, ...extra });
  target.dispatchEvent(event);
  return event;
};

async function open() {
  await act(async () => {
    window.dispatchEvent(new KeyboardEvent('keydown', { key: ',', ctrlKey: true, cancelable: true }));
  });
  await act(async () => { await vi.dynamicImportSettled(); });
  expect(row()).toBeTruthy();
}

async function mount() {
  await act(async () => root.render(createElement(App)));
  await open();
}

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  Element.prototype.scrollIntoView = vi.fn();
  localStorage.clear();
  expect(draftRecord(initial)).toBeTruthy();
  localStorage.setItem(DRAFTS_STORAGE_KEY, initial);
  container = document.body.appendChild(document.createElement('div'));
  root = createRoot(container);
  const chat = session({ id: SESSION_ID, parent_id: null, created_at: 12345 });
  invoke.mockReset().mockImplementation(async command => {
    switch (command) {
      case 'bootstrap': return snapshot({ session: chat, sessions: [chat] });
      case 'get_home_overview': return { workspace_path: snapshot().workspace_path, projects: [], sessions: [] };
      case 'get_session_archives': return { [owner.sessionId]: true };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_projects': case 'list_empty_sessions': case 'pending_questions': case 'pending_secret_requests':
        return [];
      default: throw new Error('Synthetic offline host');
    }
  });
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  Element.prototype.scrollIntoView = originalScroll;
  expect(invoke.mock.calls.filter(([cmd]) =>
    /^(send_|steer_|copy_|write_|delete_|reply_|move_session|load_session|open_session|set_session)/.test(cmd)
  )).toEqual([]);
  localStorage.clear();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it('excludes the current editor even when it is oldest, keeping its text and every retained copy', async () => {
  const extra = Object.fromEntries(Array.from({ length: MAX_DRAFT_ENTRIES - 2 }, (_, n) =>
    ['session:inactive-' + n, 'Other text ' + n]));
  const selected = 'session:original-oldest';
  const drafts = { ...active, [selected]: 'Unverified legacy text', ...extra };
  const raw = JSON.stringify({ ...JSON.parse(initial), drafts });
  expect(draftRecord(raw)).toBeTruthy();
  localStorage.setItem(DRAFTS_STORAGE_KEY, raw);
  await mount();
  const trigger = button('Review oldest chat draft');
  await act(async () => trigger.focus());
  expect(row().innerHTML).not.toContain('Unverified legacy text');
  expect(row().innerHTML).not.toContain('original-oldest');
  await click(trigger);
  expect(row().textContent).toContain('Unverified legacy draft');
  expect(row().textContent).toContain('Unverified legacy text');
  expect(row().textContent).not.toContain('Active text');
  expect(row().textContent).not.toContain('Other text');
  expect(row().textContent).not.toContain(first.text);
  expect(button('Next')).toBeUndefined();
  await click(button('Remove this draft…'));
  expect(wire()).toBe(raw);
  expect(button('Remove and save draft')).toBeUndefined();
  await click(button('Remove chat draft'));
  expect(button('Review oldest chat draft')).toBeUndefined();
  expect(loadDraftState()).toEqual({
    drafts: { ...active, ...extra }, owners: new Map(), retained: [first, second, other],
  });
  expect(invoke.mock.calls.filter(([cmd]) => cmd === 'closed_chat_owners')).toEqual([]);
});

it('finds a static preference but discloses no draft, owner or project on search or focus', async () => {
  await mount();
  for (const term of ['Kept drafts', 'saved text', 'retained copies', 'free slots']) {
    const hit = { tab: 'preferences', group: 'Preferences', label: 'Kept drafts' };
    expect(searchSettings(term).flat()).toContainEqual(hit);
    expect(paletteSettings('settings ' + term)).toContainEqual(hit);
    expect(searchSettings(term, false, 'side').flat()).not.toContainEqual(expect.objectContaining({ label: hit.label }));
  }
  expect(settingsTarget(container, 'Kept drafts')).toBe(row());
  await act(async () => button('Review kept drafts').focus());
  expect(button('Review kept drafts').getAttribute('aria-expanded')).toBe('false');
  expect(button('Review kept drafts').getAttribute('tabindex')).toBe('0');
  expect(preview()).toBeNull();
  for (const term of [first.text, second.text, owner.workspace, owner.sessionId, other.text, other.owner.workspace]) {
    expect(container.innerHTML).not.toContain(term);
    expect(searchSettings(term).flat()).toEqual([]);
  }
  expect(wire()).toBe(initial);
});

it.each(['focus', 'blur', 'other setting', 'input'])('honors a pending settings jump after %s', async reason => {
  let serial = 0;
  const frames = new Map<number, FrameRequestCallback>();
  vi.stubGlobal('requestAnimationFrame', (run: FrameRequestCallback) => {
    frames.set(++serial, run);
    return serial;
  });
  vi.stubGlobal('cancelAnimationFrame', (id: number) => frames.delete(id));
  const panel = document.createElement('div');
  panel.tabIndex = -1;
  panel.id = 'settings-panel-preferences';
  panel.innerHTML = '<div class="settings-pref-row"><span class="settings-pref-title">Kept drafts</span>' +
    '<button data-review-kept-drafts aria-expanded="false">Review kept drafts</button></div>' +
    '<div class="settings-pref-title">Spellcheck</div>';
  document.body.appendChild(panel);
  const trigger = panel.querySelector('button')!;
  const invoked = vi.fn();
  trigger.onclick = invoked;
  const jump = (label: string) => act(async () => {
    root.render(createElement(SettingsSearch, {
      activeTab: 'preferences', onSelectTab: vi.fn(), reveal: { tab: 'preferences', label, group: 'Preferences' },
    }));
  });
  try {
    vi.spyOn(document, 'hasFocus').mockReturnValue(true);
    await jump('Kept drafts');
    if (reason === 'blur') await act(async () => { window.dispatchEvent(new Event('blur')); });
    if (reason === 'other setting') await jump('Spellcheck');
    if (reason === 'input') await act(async () => { container.querySelector('input')!.focus(); });
    await act(async () => { for (const callback of frames.values()) callback(0); });
    expect(document.activeElement === trigger).toBe(reason === 'focus');
    if (reason === 'other setting') expect(document.activeElement).toBe(panel);
    if (reason === 'input') expect(document.activeElement).toBe(container.querySelector('input'));
    expect(invoked).not.toHaveBeenCalled();
    expect(wire()).toBe(initial);
  } finally {
    panel.remove();
  }
});

it('reviews one selectable version at a time and confirms removal of that exact orphaned copy', async () => {
  await mount();
  await show();
  expect(preview()?.textContent).toBe(first.text);
  expect(document.activeElement).toBe(preview());
  expect(row().querySelector('[aria-label="Original chat"]')?.getAttribute('tabindex')).toBe('0');
  expect(row().textContent).toContain('Draft 1 of 3');
  expect(row().textContent).toContain(owner.workspace);
  expect(row().textContent).not.toContain(other.owner.workspace);
  expect(row().textContent).not.toContain(second.text);
  expect(button('Previous').disabled).toBe(true);
  await click(button('Next'));
  expect(preview()?.textContent).toBe(second.text);
  expect(row().textContent).not.toContain(first.text);
  await click(button('Next'));
  expect(row().textContent).toContain(other.owner.workspace);
  expect(row().textContent).not.toContain(owner.workspace);
  expect(button('Next').disabled).toBe(true);
  await click(button('Previous'));
  expect(preview()?.textContent).toBe(second.text);
  expect(button('Remove kept draft')).toBeUndefined();
  await ask();
  expect(document.activeElement).toBe(button('Cancel'));
  expect(row().textContent).toContain('Permanently remove');
  expect(button('Next')).toBeUndefined();
  await click(button('Cancel'));
  expect(wire()).toBe(initial);
  expect(document.activeElement).toBe(preview());
  await ask();
  await remove();
  expect(loadDraftState()).toEqual({ drafts: active, owners: new Map(), retained: [first, other] });
  expect(row().textContent).toContain('Kept draft removed.');
  expect(preview()).toBeNull();
  expect(row().textContent).not.toContain(owner.workspace);
  expect(document.activeElement).toBe(button('Review kept drafts'));
  await show();
  expect(row().textContent).toContain('Draft 1 of 2');
  await click(button('Next'));
  expect(preview()?.textContent).toBe(other.text);
});

it.each(['focus', 'no target', 'pointer', 'blur', 'visibility', 'pagehide', 'escape', 'preference', 'revision', 'clear', 'tab'])(
  'retires confirmation and conceals the exact copy on %s', async event => {
    await mount();
    await show();
    await ask();
    if (event === 'revision') await storage(DRAFTS_STORAGE_KEY);
    else if (event === 'preference') await storage(PREFS_STORAGE_KEY);
    else if (event === 'clear') await storage(null);
    else if (event === 'tab') {
      await click(container.querySelector<HTMLElement>('#settings-tab-timeline')!);
      expect(row()).toBeNull();
      await click(container.querySelector<HTMLElement>('#settings-tab-preferences')!);
    } else await act(async () => {
      if (event === 'escape') keydown(button('Cancel'), 'Escape');
      else if (event === 'no target') button('Cancel').blur();
      else if (event === 'focus') container.querySelector<HTMLInputElement>('[aria-label="Search settings"]')!.focus();
      else if (event === 'pointer') document.body.dispatchEvent(new Event('pointerdown', { bubbles: true }));
      else if (event === 'visibility') document.dispatchEvent(new Event('visibilitychange'));
      else window.dispatchEvent(new Event(event));
    });
    expect(wire()).toBe(initial);
    expect(preview()).toBeNull();
    expect(row().textContent).not.toContain(owner.workspace);
    expect(button('Remove kept draft')).toBeUndefined();
    await show();
    expect(button('Remove kept draft')).toBeUndefined();
  },
);

it.each(['missing', 'corrupt', 'unavailable'])('keeps a %s record untouched', async reason => {
  if (reason === 'missing') localStorage.removeItem(DRAFTS_STORAGE_KEY);
  if (reason === 'corrupt') localStorage.setItem(DRAFTS_STORAGE_KEY, '{');
  await mount();
  const before = wire();
  const original = Storage.prototype.getItem;
  const reader = vi.spyOn(Storage.prototype, 'getItem').mockImplementation(function (this: Storage, key) {
    if (reason === 'unavailable' && key === DRAFTS_STORAGE_KEY) throw new Error('Sensitive native detail');
    return original.call(this, key);
  });
  await show();
  reader.mockRestore();
  expect(row().textContent).toContain(reason === 'missing' ? 'No kept drafts' : 'Couldn’t verify');
  expect(row().textContent).not.toContain('Sensitive native detail');
  expect(preview()).toBeNull();
  expect(wire()).toBe(before);
});

it.each(['preview', 'owner', 'prepare', 'confirm', 'quota'])('refuses changed %s without exposing a different copy', async cause => {
  await mount();
  await show();
  if (cause !== 'prepare') await ask();
  if (cause === 'preview') preview()!.textContent = 'Changed';
  if (cause === 'owner') row().querySelector<HTMLElement>('.kept-draft-review .muted')!.textContent = 'Altered';
  if (cause === 'prepare' || cause === 'confirm') {
    localStorage.setItem(DRAFTS_STORAGE_KEY, initial.replace('Active text', 'Peer edit'));
  }
  if (cause === 'quota') {
    const set = Storage.prototype.setItem;
    vi.spyOn(Storage.prototype, 'setItem').mockImplementation(function (this: Storage, key, value) {
      if (key === DRAFTS_STORAGE_KEY) throw new Error('Do not expose');
      set.call(this, key, value);
    });
  }
  const before = wire();
  if (cause === 'prepare') await ask();
  else await remove();
  expect(wire()).toBe(before);
  expect(preview()).toBeNull();
  expect(row().textContent).toContain('Couldn’t');
  expect(row().textContent).not.toContain('Do not expose');
});

it('scrolls long metadata and saved text with plain arrows while preserving selection shortcuts and page boundaries', async () => {
  await mount();
  await show();
  for (const element of [row().querySelector<HTMLElement>('[aria-label="Original chat"]')!, preview()!]) {
    Object.defineProperties(element, { clientHeight: { value: 70 }, scrollHeight: { value: 135 } });
    await act(async () => element.focus());
    expect(keydown(element, 'ArrowDown').defaultPrevented).toBe(true);
    expect(element.scrollTop).toBe(40);
    expect(keydown(element, 'ArrowDown', { shiftKey: true }).defaultPrevented).toBe(false);
    expect(element.scrollTop).toBe(40);
    expect(keydown(element, 'ArrowDown').defaultPrevented).toBe(true);
    expect(element.scrollTop).toBe(65);
    expect(keydown(element, 'ArrowDown').defaultPrevented).toBe(false);
    expect(keydown(element, 'ArrowUp').defaultPrevented).toBe(true);
    expect(element.scrollTop).toBe(25);
  }
  await click(button('Next'));
  expect(preview()?.scrollTop).toBe(0);
  expect(row().querySelector<HTMLElement>('[aria-label="Original chat"]')?.scrollTop).toBe(0);
});

it('blocks held keys, modifier shortcuts, IME input and a second click', async () => {
  await mount();
  await show();
  await ask();
  const confirm = button('Remove kept draft');
  for (const extra of [{ repeat: true }, { isComposing: true }, { ctrlKey: true }, { altKey: true }]) {
    expect(keydown(confirm, 'Enter', extra).defaultPrevented).toBe(true);
  }
  await act(async () => {
    confirm.focus();
    confirm.dispatchEvent(new MouseEvent('click', { detail: 2, bubbles: true }));
  });
  expect(wire()).toBe(initial);
  expect(preview()?.textContent).toBe(first.text);
});

it('rolls back a pending removal after the settings window loses focus', async () => {
  await mount();
  await show();
  await ask();
  const original = loadDraftState();
  let release!: () => void;
  let revision: string | undefined;
  const held = new Promise<void>(resolve => { release = resolve; });
  vi.stubGlobal('indexedDB', {});
  vi.spyOn(revisions, 'withReviewRevision').mockImplementation(async (_signal, run, scope) => {
    expect(scope).toBe('draft');
    run({ observed: revision, advance: value => { revision = value; } });
    await held;
  });
  await remove();
  expect(button('Removing…').getAttribute('aria-disabled')).toBe('true');
  expect(loadDraftState().retained).toEqual([second, other]);
  await act(async () => { window.dispatchEvent(new Event('blur')); release(); });
  expect(preview()).toBeNull();
  expect(loadDraftState()).toEqual(original);
});
