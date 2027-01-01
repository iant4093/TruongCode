// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import {
  DRAFTS_STORAGE_KEY, MAX_DRAFT_ENTRIES, MAX_RETAINED_DRAFTS, draftRecord, draftStorageKey, loadDraftState, publishDraftTransfer,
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

const compare = () => button('Compare saved versions');
const finalReview = () => button('Review new draft');
const second = { owner: original, text: 'Different text for the same chat' };
async function repeatDraft(value: string, target = replacement) {
  await mount(target);
  await open();
  await click(keep());
  await restart(original);
  expect(editor().value).toBe('');
  await edit(value);
  await restart(target);
  expect(locked()).toBe(true);
  expect(container.textContent).not.toContain(text);
  expect(container.textContent).not.toContain(value);
  await open();
  expect(preview()?.textContent).toBe(value);
  expect(keep()).toBeUndefined();
}

it.each([text, second.text])('compares saved versions one at a time before keeping a second draft %#', async value => {
  await repeatDraft(value);
  const before = wire();
  await click(compare());
  expect(preview()?.textContent).toBe(text);
  expect(document.activeElement).toBe(preview());
  expect(restore()).toBeUndefined();
  if (value !== text) expect(container.textContent).not.toContain(value);
  await click(finalReview());
  expect(preview()?.textContent).toBe(value);
  expect(document.activeElement).toBe(preview());
  expect(wire()).toBe(before);
  const same = value === text;
  await click(button(same ? 'Use saved copy and start blank' : 'Keep both and start blank'));
  expect(locked()).toBe(false);
  expect(editor().value).toBe('');
  expect(preview()).toBeNull();
  const kept = same ? [draft] : [draft, second];
  expect(loadDraftState()).toEqual({ drafts: peer, owners: new Map(), retained: kept });
  await restart(replacement);
  expect(locked()).toBe(false);
  await open();
  expect(restore()).toBeUndefined();
  await restart(original);
  await open();
  if (!same) await click(button('Next'));
  expect(preview()?.textContent).toBe(value);
  await click(restore());
  expect(editor().value).toBe(value);
  expect(loadDraftState().retained).toEqual(same ? undefined : [draft]);
  if (!same) {
    await open();
    expect(preview()?.textContent).toBe(text);
    expect(restore().disabled).toBe(true);
    await edit('');
    await open();
    await click(restore());
    expect(editor().value).toBe(text);
    expect(loadDraftState().retained).toBeUndefined();
  }
});

it('keeps three versions when an unchanged chat moves repeatedly between projects', async () => {
  const target = { ...original, workspace: '/different' };
  await repeatDraft(second.text, target);
  await click(compare());
  await click(finalReview());
  await click(button('Keep both and start blank'));
  await restart(original);
  await edit('Third');
  await restart(target);
  await open();
  await click(compare());
  expect(preview()?.textContent).toBe(text);
  await click(button('Review next version'));
  expect(preview()?.textContent).toBe(second.text);
  await click(finalReview());
  expect(preview()?.textContent).toBe('Third');
  await click(button('Keep all and start blank'));
  expect(loadDraftState().retained).toEqual([draft, second, { owner: original, text: 'Third' }]);
  await restart(original);
  await open();
  await click(restore());
  expect(editor().value).toBe(text);
  expect(loadDraftState().retained).toEqual([second, { owner: original, text: 'Third' }]);
});

it.each(['blur', 'focus', 'peer', 'changed bytes', 'archive'])(
  'retires the entire repeated review after %s', async cause => {
    await repeatDraft(second.text);
    const before = wire();
    await click(compare());
    if (cause === 'changed bytes') {
      preview()!.textContent = 'Different';
      await click(finalReview());
    } else if (cause === 'archive') {
      await click(finalReview());
      archives.mockResolvedValue({ [id]: true });
      await click(button('Keep both and start blank'));
      expect(container.querySelector('.retained-drafts [role="alert"]')).not.toBeNull();
      await click(summary());
    } else await act(async () => {
      if (cause === 'focus') editor().focus();
      if (cause === 'blur') window.dispatchEvent(new Event('blur'));
      if (cause === 'peer') window.dispatchEvent(new StorageEvent('storage', { key: DRAFTS_STORAGE_KEY }));
    });
    expect(preview()).toBeNull();
    expect(locked()).toBe(true);
    expect(wire()).toBe(before);
    await open();
    expect(compare()).toBeDefined();
    expect(button('Keep both and start blank')).toBeUndefined();
  },
);

it('does not approve a different earlier version when a peer changed it with the same active text', async () => {
  await repeatDraft(second.text);
  await click(compare());
  await click(finalReview());
  const newer = JSON.stringify({ ...JSON.parse(wire() ?? ''), retained: [{ owner: original, text: 'Newer version' }] });
  localStorage.setItem(DRAFTS_STORAGE_KEY, newer);
  await click(button('Keep both and start blank'));
  expect(wire()).toBe(newer);
  expect(locked()).toBe(true);
  expect(container.textContent).not.toContain('Newer version');
  expect(container.querySelector('.retained-drafts [role="alert"]')).not.toBeNull();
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

it('provides the local review path at capacity and unlocks only after one confirmed removal and a fresh keep', async () => {
  const retained = Array.from({ length: MAX_RETAINED_DRAFTS }, (_, index) => ({
    owner: { ...original, sessionId: 'orphan-' + index }, text: 'Unreachable text ' + index,
  }));
  for (const entry of retained) {
    expect(saveNamedDraft(entry.owner.sessionId, '', entry.text, {}, localStorage, entry.owner)).toBe(true);
    const chat = { ...entry.owner, createdAt: replacement.createdAt };
    expect(publishDraftTransfer({ kind: 'keep', chat, draft: entry }, localStorage)).toBeTruthy();
  }
  const before = wire();
  expect(draftRecord(before)?.retained).toEqual(retained);
  await mount();
  await open();
  await click(keep());
  expect(locked()).toBe(true);
  await click(button('Review kept drafts in Settings'));
  await act(async () => { await vi.dynamicImportSettled(); });
  const settingsButton = (label: string) => Array.from(container.querySelectorAll<HTMLButtonElement>('button'))
    .find(node => node.textContent === label)!;
  expect(container.textContent).not.toContain('Unreachable text');
  expect(container.textContent).not.toContain(text);
  expect(wire()).toBe(before);
  await click(settingsButton('Review kept drafts'));
  await click(settingsButton('Remove this copy…'));
  expect(wire()).toBe(before);
  await click(settingsButton('Remove kept draft'));
  expect(loadDraftState().retained).toEqual(retained.slice(1));
  await click(settingsButton('Back to workbench'));
  expect(locked()).toBe(true);
  expect(preview()).toBeNull();
  await open();
  await click(keep());
  expect(locked()).toBe(false);
  expect(loadDraftState().retained).toEqual([...retained.slice(1), draft]);
  await restart(original);
  await open();
  await click(restore());
  expect(editor().value).toBe(text);
  expect(loadDraftState().retained).toEqual(retained.slice(1));
});

const activeBody = 'A new question\nStill editing.';
const oldestBody = 'Archived question\n  Preserve whitespace.';
const oldestKey = 'session:oldest';
const manageButton = (label: string) => Array.from(container.querySelectorAll<HTMLButtonElement>('button'))
  .find(node => node.textContent === label)!;
const unsaved = () => container.querySelector<HTMLElement>('.draft-unsaved');
const activeText = () => container.querySelector<HTMLElement>('[aria-label="Oldest chat draft text"]');
const releaseDrafts = async () => {
  await click(manageButton('Review chat drafts in Settings'));
  await act(async () => { await vi.dynamicImportSettled(); });
};
const askOldest = async () => {
  await click(manageButton('Review oldest chat draft'));
  expect(activeText()?.textContent).toBe(oldestBody);
  expect(document.activeElement).toBe(activeText());
  expect(container.textContent).not.toContain('Other saved text');
  expect(container.textContent).not.toContain(activeBody);
  expect(container.textContent).not.toContain('Original question');
  await click(manageButton('Remove this draft…'));
  expect(document.activeElement).toBe(manageButton('Cancel'));
};
function fullActive(legacy = false) {
  const more = Object.fromEntries(Array.from({ length: MAX_DRAFT_ENTRIES - 2 }, (_, i) =>
    ['session:unreachable-' + i, 'Other saved text ' + i]));
  const drafts = { [oldestKey]: oldestBody, ...more, ...peer };
  const owners = legacy ? undefined : { [oldestKey]: { workspace: '/previously/removed', createdAt: 42 } };
  const { kind, workspace, sessionId, createdAt } = original;
  const retained = [{ owner: { kind, workspace, sessionId, createdAt }, text }];
  const raw = JSON.stringify({ version: 1, drafts, owners, retained });
  expect(draftRecord(raw)).toBeTruthy();
  localStorage.setItem(DRAFTS_STORAGE_KEY, raw);
  return raw;
}

it.each([true, false])('keeps typing live and explicitly saves only the exact blocked editor (legacy %s)', async legacy => {
  const before = fullActive(legacy);
  await mount();
  await edit('First word');
  await edit(activeBody);
  expect(wire()).toBe(before);
  expect(editor().value).toBe(activeBody);
  expect(locked()).toBe(false);
  expect(unsaved()?.textContent).toContain('This draft has not been saved');
  await releaseDrafts();
  const trigger = manageButton('Review oldest chat draft');
  await act(async () => trigger.focus());
  expect(activeText()).toBeNull();
  expect(container.innerHTML).not.toContain(oldestBody);
  expect(container.innerHTML).not.toContain('/previously/removed');
  await askOldest();
  expect(container.textContent).toContain(legacy ? 'Unverified legacy draft' : '/previously/removed');
  expect(container.textContent).toContain('save the unsaved text in your current chat');
  await click(manageButton('Cancel'));
  expect(wire()).toBe(before);
  expect(document.activeElement).toBe(activeText());
  await click(manageButton('Remove this draft…'));
  await click(manageButton('Remove and save draft'));
  expect(container.textContent).toContain('Your current draft was saved');
  const prior = draftRecord(before)!;
  delete prior.drafts[oldestKey];
  expect(loadDraftState()).toEqual({
    drafts: { ...prior.drafts, [key]: activeBody }, owners: new Map([[id, replacement]]), retained: [draft],
  });
  expect(lookup).toHaveBeenCalledExactlyOnceWith({ sessionIds: [id] });
  expect(activeText()).toBeNull();
  await click(manageButton('Back to workbench'));
  expect(editor().value).toBe(activeBody);
  expect(unsaved()).toBeNull();
  await restart(replacement);
  expect(editor().value).toBe(activeBody);
  expect(unsaved()).toBeNull();
});

it('makes a free slot explicit before a separate, deliberate restore of a kept copy', async () => {
  const before = fullActive();
  await mount(original);
  await open();
  expect(restore().disabled).toBe(true);
  await releaseDrafts();
  await askOldest();
  expect(manageButton('Remove and save draft')).toBeUndefined();
  expect(wire()).toBe(before);
  await click(manageButton('Remove chat draft'));
  expect(manageButton('Review oldest chat draft')).toBeUndefined();
  expect(lookup).not.toHaveBeenCalled();
  await click(manageButton('Back to workbench'));
  expect(editor().value).toBe('');
  expect(loadDraftState().retained).toEqual([draft]);
  await open();
  expect(restore().disabled).toBe(false);
  await click(restore());
  expect(editor().value).toBe(text);
  expect(loadDraftState().drafts[oldestKey]).toBeUndefined();
  expect(loadDraftState().retained).toBeUndefined();
});

it.each(['blur', 'storage', 'archive', 'owner', 'moved', 'quota', 'hidden', 'adjacent', 'tamper', 'edited again'])(
  'keeps text recoverable without authorizing a full-slot save after %s', async cause => {
    let expected = fullActive();
    await mount();
    await edit(activeBody);
    await releaseDrafts();
    await askOldest();
    if (cause === 'blur') await act(async () => { window.dispatchEvent(new Event('blur')); });
    else if (cause === 'storage') await act(async () => {
      window.dispatchEvent(new StorageEvent('storage', { key: DRAFTS_STORAGE_KEY }));
    });
    else if (cause === 'archive') archives.mockResolvedValue({ [id]: true });
    else if (cause === 'owner') lookup.mockResolvedValue([hostRow(original)]);
    else if (cause === 'moved') lookup.mockResolvedValue([hostRow(moved)]);
    else if (cause === 'hidden') lookup.mockResolvedValue([]);
    else if (cause === 'adjacent') {
      expected = expected.replace('Other saved text 3', 'Later peer edit');
      localStorage.setItem(DRAFTS_STORAGE_KEY, expected);
    } else if (cause === 'tamper') activeText()!.textContent = 'Different text';
    else if (cause === 'edited again') {
      await click(manageButton('Back to workbench'));
      expect(editor().value).toBe(activeBody);
      await edit('Updated again');
      expect(unsaved()).not.toBeNull();
      await releaseDrafts();
    }
    const quota = cause === 'quota' ? vi.spyOn(Storage.prototype, 'setItem')
      .mockImplementation(() => { throw Error('Full'); }) : null;
    if (cause === 'blur' || cause === 'storage' || cause === 'edited again') {
      expect(manageButton('Remove and save draft')).toBeUndefined();
    } else await click(manageButton('Remove and save draft'));
    quota?.mockRestore();
    expect(activeText()).toBeNull();
    expect(wire()).toBe(expected);
    await click(manageButton('Back to workbench'));
    expect(editor().value).toBe(cause === 'edited again' ? 'Updated again' : activeBody);
    expect(locked()).toBe(false);
    expect(unsaved()?.textContent).toContain('not been saved');
    expect(wire()).toBe(expected);
  });

it('waits for the user to retry when a peer frees a slot, without removing a second draft', async () => {
  const before = fullActive();
  await mount();
  await edit(activeBody);
  const stored = JSON.parse(before);
  delete stored.drafts[oldestKey];
  delete stored.owners;
  const reduced = JSON.stringify(stored);
  localStorage.setItem(DRAFTS_STORAGE_KEY, reduced);
  await act(async () => { window.dispatchEvent(new StorageEvent('storage', { key: DRAFTS_STORAGE_KEY })); });
  expect(wire()).toBe(reduced);
  expect(manageButton('Review chat drafts in Settings')).toBeUndefined();
  expect(unsaved()?.textContent).toContain('not been saved');
  await click(manageButton('Retry saving draft'));
  expect(loadDraftState().drafts).toEqual({ ...stored.drafts, [key]: activeBody });
  expect(loadDraftState().owners.get(id)).toEqual(replacement);
  expect(unsaved()).toBeNull();
  expect(editor().value).toBe(activeBody);
  expect(document.activeElement).toBe(editor());
});

it.each(['blur', 'edit', 'other writer'])('retires a manual retry on %s while checking the owner', async cause => {
  const before = fullActive();
  await mount();
  await edit(activeBody);
  const stored = JSON.parse(before);
  delete stored.drafts[oldestKey];
  delete stored.owners;
  const reduced = JSON.stringify(stored);
  localStorage.setItem(DRAFTS_STORAGE_KEY, reduced);
  await act(async () => { window.dispatchEvent(new StorageEvent('storage', { key: DRAFTS_STORAGE_KEY })); });
  let finish!: () => void;
  lookup.mockImplementationOnce(async () => {
    await new Promise<void>(resolve => { finish = resolve; });
    return [hostRow(replacement)];
  });
  await click(manageButton('Retry saving draft'));
  let expected = reduced;
  if (cause === 'blur') await act(async () => {
    window.dispatchEvent(new Event('blur'));
    window.dispatchEvent(new Event('focus'));
  });
  else if (cause === 'edit') await edit('Newer typing');
  else {
    expected = JSON.stringify({ ...stored, drafts: { ...stored.drafts, 'session:neighbor': 'New text' } });
    localStorage.setItem(DRAFTS_STORAGE_KEY, expected);
    await act(async () => { window.dispatchEvent(new StorageEvent('storage', { key: DRAFTS_STORAGE_KEY })); });
  }
  await act(async () => finish());
  if (cause === 'edit') {
    expect(loadDraftState().drafts).toEqual({ ...stored.drafts, [key]: 'Newer typing' });
    expect(editor().value).toBe('Newer typing');
    expect(unsaved()).toBeNull();
  } else {
    expect(wire()).toBe(expected);
    expect(editor().value).toBe(activeBody);
    expect(unsaved()?.textContent).toContain('not been saved');
  }
});

it('explains a full active draft collection before an unfulfillable restore', async () => {
  const drafts = Object.fromEntries(Array.from({ length: MAX_DRAFT_ENTRIES - 1 }, (_, n) => ['session:orphan-' + n, 'Other']));
  expect(publishDraftTransfer({ kind: 'keep', chat: replacement, draft }, localStorage)).toBeTruthy();
  const before = JSON.stringify({ ...JSON.parse(wire() ?? ''), drafts: { ...peer, ...drafts } });
  localStorage.setItem(DRAFTS_STORAGE_KEY, before);
  expect(draftRecord(before)?.retained).toEqual([draft]);
  await mount(original);
  await open();
  expect(preview()?.textContent).toBe(text);
  expect(restore().disabled).toBe(true);
  expect(container.textContent).toContain('All chat draft slots are in use');
  expect(wire()).toBe(before);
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

it('gives WebKit a tab stop for the disclosure and every version and confirmation control', async () => {
  await repeatDraft(second.text);
  expect(summary().closest('details')?.getAttribute('tabindex')).toBeNull();
  for (const control of [summary(), button('Previous'), button('Next'), compare()]) {
    expect(control.getAttribute('tabindex')).toBe('0');
  }
  await click(compare());
  expect(finalReview().getAttribute('tabindex')).toBe('0');
  await click(finalReview());
  expect(button('Keep both and start blank').getAttribute('tabindex')).toBe('0');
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
