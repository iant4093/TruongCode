// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
  DRAFTS_STORAGE_KEY, MAX_DRAFT_ENTRIES, MAX_DRAFT_LENGTH, MAX_RETAINED_DRAFTS,
  draftRecord, draftStorageKey, loadDraftState, loadDrafts, publishDraftTransfer, rebindSavedDraft,
  removeSavedDrafts, replaceSavedDraft, saveDrafts, saveNamedDraft, type DraftOwner, type DraftTransfer,
} from '../lib/drafts';
import { DraftWrites } from '../lib/draftSync';
import * as revisions from '../lib/reviewCommentRevision';

const id = 'original';
const key = draftStorageKey(id);
const text = 'A saved question\nKeep the exact line breaks.';
const a: DraftOwner = { kind: 'chat', workspace: 'C:\\work\\one', sessionId: id, createdAt: 5 };
const b: DraftOwner = { ...a, createdAt: 7 };
const moved = { ...b, workspace: '/work/next' };
const peer = { ...a, sessionId: 'peer' };
const draft = { owner: a, text };
const keep: DraftTransfer = { kind: 'keep', draft, chat: b };
const restore: DraftTransfer = { kind: 'restore', draft, chat: a };
const seed = (owner = a, value = text) => {
  const { drafts, owners } = loadDraftState();
  expect(saveNamedDraft(owner.sessionId, '', value, drafts, localStorage, owner, owners)).toBe(true);
};
const wire = () => localStorage.getItem(DRAFTS_STORAGE_KEY);
const transfer = (request: DraftTransfer) => publishDraftTransfer(request, localStorage);

beforeEach(() => localStorage.clear());
afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  localStorage.clear();
});

describe('reviewed local draft recovery', () => {
  it('keeps only on explicit review and restores only to the exact empty original', () => {
    seed();
    seed(peer, 'Other');
    expect(loadDraftState().retained).toBeUndefined();
    expect(transfer(keep)).toBeTypeOf('function');
    expect(loadDraftState()).toEqual({
      drafts: { 'session:peer': 'Other' }, owners: new Map([['peer', peer]]), retained: [draft],
    });
    expect(transfer(keep)).toBeNull();
    expect(saveDrafts({})).toBe(false);
    expect(transfer({ ...restore, chat: b })).toBeNull();
    expect(transfer({ ...restore, chat: { ...a, workspace: '/wrong' } })).toBeNull();
    expect(transfer({ ...restore, draft: { owner: a, text: 'Changed' } })).toBeNull();
    expect(transfer(restore)).toBeTypeOf('function');
    expect(transfer(restore)).toBeNull();
    expect(loadDraftState()).toEqual({
      drafts: { 'session:peer': 'Other', [key]: text }, owners: new Map([[id, a], ['peer', peer]]),
    });
  });

  it('preserves independent text through another edit, move, deletion and repeated replacements', () => {
    seed();
    expect(transfer(keep)).toBeTruthy();
    seed(b, text);
    expect(transfer(restore)).toBeNull();
    expect(rebindSavedDraft(b, moved, text)).toBe(true);
    expect(replaceSavedDraft(id, text, 'Second', undefined, moved)).toBeTruthy();
    expect(loadDraftState().retained).toEqual([draft]);
    const second = { owner: moved, text: 'Second' };
    expect(transfer({ kind: 'keep', draft: second, chat: a })).toBeTruthy();
    seed(peer, 'Still active');
    expect(removeSavedDrafts(new Set([id]), localStorage, loadDraftState())).toBe(true);
    expect(loadDraftState().retained).toEqual([draft, second]);
    expect(transfer(restore)).toBeTruthy();
    expect(loadDraftState().retained).toEqual([second]);
    expect(loadDrafts()).toEqual({ [key]: text, 'session:peer': 'Still active' });
    expect(transfer({ kind: 'restore', draft: second, chat: moved })).toBeNull();
  });

  it('rejects unbound, duplicate, missing, stale, equal-owner and unrelated reviews', () => {
    expect(saveDrafts({ [key]: text })).toBe(true);
    expect(transfer(keep)).toBeNull();
    expect(saveDrafts({})).toBe(true);
    seed();
    const old = wire();
    for (const request of [
      { ...keep, chat: a }, { ...keep, chat: peer }, { ...keep, draft: { owner: b, text }, chat: moved },
      { ...keep, chat: { ...b, createdAt: 0 } }, { ...keep, draft: { ...draft, text: text + ' ' } },
    ]) expect(transfer(request)).toBeNull();
    expect(wire()).toBe(old);
    expect(transfer(keep)).toBeTruthy();
    seed(a, 'Another version');
    const duplicate = wire();
    expect(transfer({ ...keep, draft: { owner: a, text: 'Another version' } })).toBeNull();
    expect(wire()).toBe(duplicate);
  });

  it.each([
    [], [draft, draft], [{ ...draft, owner: { ...a, createdAt: -1 } }],
    [{ ...draft, owner: { ...a, kind: 'draft' } }], [{ ...draft, reason: 'untrusted' }],
    [{ ...draft, text: '/side hidden' }], [{ ...draft, text: '' }],
    [{ ...draft, text: 'x'.repeat(MAX_DRAFT_LENGTH + 1) }],
    Array.from({ length: MAX_RETAINED_DRAFTS + 1 }, (_, i) => ({ owner: { ...a, createdAt: i + 1 }, text })),
  ].map(retained => ({ retained })))('rejects malformed or unbounded retained data $# without normalizing', ({ retained }) => {
    const raw = JSON.stringify({ version: 1, drafts: {}, retained });
    localStorage.setItem(DRAFTS_STORAGE_KEY, raw);
    expect(draftRecord(raw)).toBeNull();
    expect(loadDraftState().retained).toBeUndefined();
    expect(transfer(restore)).toBeNull();
    expect(saveNamedDraft(id, '', text, {}, localStorage, b)).toBe(false);
    expect(wire()).toBe(raw);
  });

  it('never prunes active or retained drafts when either collection is full', () => {
    for (let n = 0; n < MAX_RETAINED_DRAFTS; n++) {
      const owner = { ...a, createdAt: n + 100 };
      seed(owner);
      expect(transfer({ ...keep, draft: { owner, text } })).toBeTruthy();
    }
    seed();
    const full = wire();
    expect(transfer(keep)).toBeNull();
    expect(wire()).toBe(full);
    expect(replaceSavedDraft(id, text, '', undefined, a)).toBeTruthy();
    for (let n = 0; n < MAX_DRAFT_ENTRIES; n++) seed({ ...a, sessionId: 'peer-' + n });
    const occupied = wire();
    const first = { ...a, createdAt: 100 };
    expect(transfer({ ...restore, chat: first, draft: { owner: first, text } })).toBeNull();
    expect(wire()).toBe(occupied);
  });

  it('leaves the original and other stamps in place after quota failure or a later competing change', () => {
    seed();
    seed(peer, 'Untouched');
    const before = wire();
    const deny = vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => { throw Error('full'); });
    expect(transfer(keep)).toBeNull();
    expect(wire()).toBe(before);
    deny.mockRestore();
    expect(rebindSavedDraft(a, { ...a, workspace: '/elsewhere' }, text)).toBe(true);
    const latest = wire();
    expect(transfer(keep)).toBeNull();
    expect(wire()).toBe(latest);
  });
});

describe('serialized keep and restore', () => {
  function gate(point: 'admission' | 'commit') {
    let release!: () => void;
    let revision: string | undefined;
    const waiting = new Promise<void>(resolve => { release = resolve; });
    vi.stubGlobal('indexedDB', {});
    vi.spyOn(revisions, 'withReviewRevision').mockImplementation(async (_signal, visit, scope) => {
      expect(scope).toBe('draft');
      if (point === 'admission') await waiting;
      visit({ observed: revision, advance: value => { revision = value; } });
      if (point === 'commit') await waiting;
    });
    return release;
  }

  it.each(['admission', 'commit'] as const)('retires both directions after losing review at %s', async point => {
    for (const action of [keep, restore]) {
      localStorage.clear();
      seed();
      if (action === restore) expect(transfer(keep)).toBeTruthy();
      const original = loadDraftState();
      const release = gate(point);
      const writer = new DraftWrites();
      const done = vi.fn();
      let current = true;
      writer.transfer(action, () => current, done);
      if (point === 'commit') expect(loadDraftState()).not.toEqual(original);
      current = false;
      release();
      await writer.pending;
      expect(done).toHaveBeenCalledExactlyOnceWith(false);
      expect(loadDraftState()).toEqual(original);
    }
  });

  it('takes the review by value and serializes the replacement editor behind a keep', async () => {
    seed();
    const release = gate('admission');
    const writer = new DraftWrites();
    const done = vi.fn();
    const failed = vi.fn();
    const request = { ...keep, draft: { ...draft, owner: { ...a } }, chat: { ...b } };
    writer.transfer(request, () => true, done);
    request.draft.text = 'A different review';
    request.draft.owner.createdAt++;
    request.chat.sessionId = peer.sessionId;
    writer.edit(id, 'New editor', {}, false, failed, b);
    release();
    await writer.pending;
    expect(done).toHaveBeenCalledExactlyOnceWith(true);
    expect(failed).not.toHaveBeenCalled();
    expect(loadDraftState()).toEqual({
      drafts: { [key]: 'New editor' }, owners: new Map([[id, b]]), retained: [draft],
    });
  });

  it('does not reverse a newer publication after losing review during commit', async () => {
    seed();
    const release = gate('commit');
    const writer = new DraftWrites();
    const done = vi.fn();
    let current = true;
    writer.transfer(keep, () => current, done);
    expect(loadDraftState().retained).toEqual([draft]);
    const newer = JSON.stringify({
      version: 1, drafts: { [key]: 'Replacement' }, revision: 'dc-' + 'e'.repeat(32),
      owners: { [key]: { workspace: b.workspace, createdAt: b.createdAt } }, retained: [draft],
    });
    expect(draftRecord(newer)?.owners.get(id)).toEqual(b);
    localStorage.setItem(DRAFTS_STORAGE_KEY, newer);
    current = false;
    release();
    await writer.pending;
    expect(done).toHaveBeenCalledExactlyOnceWith(false);
    expect(wire()).toBe(newer);
  });

  it('does not retire unacknowledged local edits even if the disk still contains the old review', async () => {
    seed();
    const before = wire();
    const writer = new DraftWrites();
    const warn = vi.fn();
    const denied = vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => { throw Error('Full'); });
    writer.edit(id, 'Still editing', loadDrafts(), false, warn, a);
    await writer.pending;
    denied.mockRestore();
    expect(warn).toHaveBeenCalledOnce();
    const done = vi.fn();
    writer.transfer(keep, () => true, done);
    await writer.pending;
    expect(done).toHaveBeenCalledExactlyOnceWith(false);
    expect(writer.unsavedFor(id)).toBe(true);
    expect(wire()).toBe(before);
  });

  it('refuses a stale keep after another window changes the owner without changing the text', async () => {
    seed();
    const release = gate('admission');
    const writer = new DraftWrites();
    const done = vi.fn();
    writer.transfer(keep, () => true, done);
    expect(rebindSavedDraft(a, { ...a, workspace: '/other' }, text)).toBe(true);
    const peerWire = wire();
    release();
    await writer.pending;
    expect(done).toHaveBeenCalledExactlyOnceWith(false);
    expect(wire()).toBe(peerWire);
  });
});
