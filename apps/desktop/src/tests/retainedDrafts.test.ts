// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
  DRAFTS_STORAGE_KEY, MAX_DRAFT_ENTRIES, MAX_DRAFT_LENGTH, MAX_RETAINED_DRAFTS,
  draftRecord, draftStorageKey, loadDraftState, loadDrafts, publishDraftTransfer, rebindSavedDraft,
  prepareRetainedRemoval, removeSavedDrafts, replaceSavedDraft, reviewRetainedDraft, saveDrafts, saveNamedDraft,
  draftSlotsFull, prepareActiveRemoval, reviewOldestActiveDraft,
  type ActiveRemoval, type DraftOwner, type DraftTransfer, type RetainedRemoval,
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

describe('reviewed versions of the same draft', () => {
  const second = { owner: a, text: text + ' ' };
  const third = { owner: a, text: 'Another question' };
  const elsewhere = { owner: moved, text };
  const repeat: DraftTransfer = { ...keep, draft: second, reviewedVersions: [draft] };

  it('preserves review order and promotes only the next matching version after exact restore', () => {
    for (const request of [
      keep, repeat, { ...keep, draft: elsewhere }, { ...keep, draft: third, reviewedVersions: [draft, second] },
    ]) {
      seed(request.draft.owner, request.draft.text);
      expect(transfer(request)).toBeTruthy();
    }
    seed(peer, 'Peer text');
    const before = wire();
    expect(loadDraftState().retained).toEqual([draft, second, elsewhere, third]);
    expect(JSON.parse(before ?? '')).toMatchObject({
      version: 1, drafts: { 'session:peer': 'Peer text' }, retained: [draft, elsewhere],
      retainedVersions: [{ index: 1, draft: second }, { index: 3, draft: third }],
    });
    for (const reviewedVersions of [undefined, [draft, third], [draft, third, second], [elsewhere, second, third]]) {
      expect(transfer({ ...restore, reviewedVersions })).toBeNull();
      expect(wire()).toBe(before);
    }
    const reviewedVersions = [draft, second, third];
    const undo = transfer({ ...restore, reviewedVersions });
    expect(loadDraftState().retained).toEqual([second, elsewhere, third]);
    expect(loadDrafts()).toEqual({ 'session:peer': 'Peer text', [key]: text });
    expect(undo?.(localStorage)).toBe(true);
    expect(wire()).toBe(before);
    expect(transfer({ ...restore, draft: second, reviewedVersions })).toBeTruthy();
    expect(loadDraftState().retained).toEqual([draft, elsewhere, third]);
    expect(loadDrafts()).toEqual({ 'session:peer': 'Peer text', [key]: second.text });
  });

  it('requires exact matching versions before keeping another copy of a previously seen owner', () => {
    seed();
    expect(transfer(keep)).toBeTruthy();
    seed(a, second.text);
    const before = wire();
    for (const reviewedVersions of [[], [second], [elsewhere], [draft, draft], [{ ...draft, extra: 1 }]]) {
      expect(transfer({ ...repeat, reviewedVersions })).toBeNull();
      expect(wire()).toBe(before);
    }
    const undo = transfer(repeat);
    expect(loadDraftState().retained).toEqual([draft, second]);
    seed(peer, 'A later write');
    const newer = wire();
    expect(undo?.(localStorage)).toBe(false);
    expect(wire()).toBe(newer);
  });

  it('can reuse identical reviewed bytes even when full without changing their order or removing the original', () => {
    const reviewedVersions: (typeof draft)[] = [];
    for (let n = 0; n < MAX_RETAINED_DRAFTS; n++) {
      const version = { owner: a, text: String(n) };
      seed(a, version.text);
      expect(transfer({ ...keep, draft: version, reviewedVersions })).toBeTruthy();
      reviewedVersions.push(version);
    }
    seed(a, third.text);
    const full = wire();
    expect(transfer({ ...keep, draft: third, reviewedVersions })).toBeNull();
    expect(wire()).toBe(full);
    const identical = reviewedVersions[4];
    expect(replaceSavedDraft(id, third.text, identical.text, localStorage, a)).toBeTruthy();
    const again = wire();
    const undo = transfer({ ...keep, draft: identical, reviewedVersions });
    expect(loadDraftState().retained).toEqual(reviewedVersions);
    expect(loadDrafts()).toEqual({});
    expect(undo?.(localStorage)).toBe(true);
    expect(wire()).toBe(again);
  });

  it('refuses invalid extra rows without invalidating the original v1 format', () => {
    for (const retainedVersions of [
      [], [{ index: 0, draft: second }], [{ index: 2, draft: second }],
      [{ index: 1, draft }], [{ index: 1, draft: elsewhere }], [{ index: 1, draft: { ...second, text: '/side x' } }],
      [{ index: 1, draft: second }, { index: 1, draft: third }],
      [{ index: 1, draft: second }, { index: 2, draft: second }],
      Array.from({ length: MAX_RETAINED_DRAFTS }, (_, i) => ({ index: i + 1, draft: { ...draft, text: String(i) } })),
    ]) {
      const raw = JSON.stringify({ version: 1, drafts: {}, retained: [draft], retainedVersions });
      localStorage.setItem(DRAFTS_STORAGE_KEY, raw);
      expect(draftRecord(raw)).toBeNull();
      expect(loadDraftState().retained).toBeUndefined();
      expect(transfer(restore)).toBeNull();
      expect(wire()).toBe(raw);
    }
    const raw = JSON.stringify({ version: 1, drafts: {}, retained: [draft] });
    expect(draftRecord(raw)?.retained).toEqual([draft]);
    expect(draftRecord(JSON.stringify({ version: 1, drafts: {}, retainedVersions: [{ index: 1, draft }] }))).toBeNull();
  });
});

function review(index = 0) {
  const item = reviewRetainedDraft(index);
  if (typeof item === 'string') throw new Error('Missing review');
  return item;
}

function prepare(index = 0) {
  const removal = prepareRetainedRemoval(review(index));
  if (!removal) throw new Error('Missing confirmation');
  return removal;
}

async function remove(removal: RetainedRemoval, writer = new DraftWrites(), current = (_written: boolean) => true) {
  const done = vi.fn();
  writer.removeRetained(removal, current, done);
  await writer.pending;
  expect(done).toHaveBeenCalledOnce();
  return done.mock.calls[0][0];
}

describe('single confirmed retained copy removal', () => {
  const next = { ...draft, text: 'Different version' };
  function multiple() {
    seed();
    expect(transfer(keep)).toBeTruthy();
    seed(a, next.text);
    expect(transfer({ ...keep, draft: next, reviewedVersions: [draft] })).toBeTruthy();
    seed(b, 'Active replacement');
    seed(peer, 'Still private');
  }

  it('reviews exactly one immutable item without returning the rest of the wire or changing any entry', () => {
    expect(reviewRetainedDraft()).toBe('empty');
    multiple();
    const before = wire();
    const first = review();
    expect(first).toEqual({ index: 0, count: 2, draft });
    for (const value of [first, first.draft, first.draft.owner]) expect(Object.isFrozen(value)).toBe(true);
    expect(reviewRetainedDraft(1, first)).toEqual({ index: 1, count: 2, draft: next });
    expect(prepareRetainedRemoval(first)).toEqual({ ...first, confirming: true });
    for (const index of [-1, 0.5, 2, Infinity]) expect(reviewRetainedDraft(index)).toBe('unavailable');
    expect(reviewRetainedDraft(0, { ...first })).toBe('unavailable');
    expect(prepareRetainedRemoval({ ...first })).toBeNull();
    expect(wire()).toBe(before);
  });

  it.each([0, 1])('removes only version %i, never the active editor or a neighbor', async index => {
    multiple();
    const before = loadDraftState();
    const ticket = prepare(index);
    expect(await remove(ticket)).toBe(true);
    expect(loadDraftState()).toEqual({ ...before, retained: [index ? draft : next] });
    expect(wire()).not.toContain('retainedVersions');
    expect(await remove(ticket)).toBe(false);
    expect(await remove(prepare())).toBe(true);
    expect(reviewRetainedDraft()).toBe('empty');
    expect(loadDraftState()).toEqual({ drafts: before.drafts, owners: before.owners });
  });

  it('refuses a forged confirmation and consumes a declined one even if its bytes never changed', async () => {
    multiple();
    const before = wire();
    const ticket = prepare();
    expect(await remove({ ...ticket })).toBe(false);
    expect(await remove({ ...review(), confirming: true })).toBe(false);
    expect(await remove(ticket, new DraftWrites(), () => false)).toBe(false);
    expect(await remove(ticket)).toBe(false);
    expect(wire()).toBe(before);
  });

  it('rejects changed adjacent bytes between review, confirmation or publication', async () => {
    multiple();
    const item = review();
    const ticket = prepare();
    expect(replaceSavedDraft('peer', 'Still private', 'Edited', localStorage, peer)).toBeTruthy();
    const newer = wire();
    expect(reviewRetainedDraft(1, item)).toBe('unavailable');
    expect(prepareRetainedRemoval(item)).toBeNull();
    expect(await remove(ticket)).toBe(false);
    expect(wire()).toBe(newer);
  });

  it('never drops an unacknowledged edit for an active chat with the same ID', async () => {
    multiple();
    const writer = new DraftWrites();
    const warn = vi.fn();
    const quota = vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => { throw Error('Full'); });
    writer.edit(id, 'Unsaved', loadDrafts(), false, warn, b);
    await writer.pending;
    expect(warn).toHaveBeenCalledOnce();
    quota.mockRestore();
    expect(writer.unsavedFor(id)).toBe(true);
    expect(await remove(prepare(), writer)).toBe(true);
    expect(writer.unsavedFor(id)).toBe(true);
    expect(loadDrafts()[key]).toBe('Active replacement');
  });

  it('refuses unavailable, malformed, full or unsigned storage without normalizing or retrying', async () => {
    multiple();
    const ticket = prepare();
    const before = wire();
    expect(reviewRetainedDraft(0, undefined, null)).toBe('unavailable');
    expect(prepareRetainedRemoval(review(), null)).toBeNull();
    const deny = vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => { throw Error('Full'); });
    expect(await remove(ticket)).toBe(false);
    deny.mockRestore();
    expect(wire()).toBe(before);
    const unsigned = JSON.stringify({ version: 1, drafts: {}, revision: 'dc-' + 'e'.repeat(32), retained: [draft] });
    localStorage.setItem(DRAFTS_STORAGE_KEY, unsigned);
    expect(await remove(prepare())).toBe(false);
    expect(wire()).toBe(unsigned);
    localStorage.setItem(DRAFTS_STORAGE_KEY, '{');
    expect(reviewRetainedDraft()).toBe('unavailable');
    expect(wire()).toBe('{');
  });

  it('reopens one slot at capacity while preserving all neighboring drafts', async () => {
    for (let n = 0; n < MAX_RETAINED_DRAFTS; n++) {
      const owner = { ...a, sessionId: 'orphan-' + n };
      seed(owner);
      expect(transfer({ kind: 'keep', draft: { owner, text }, chat: { ...owner, createdAt: 10 } })).toBeTruthy();
    }
    seed();
    expect(transfer(keep)).toBeNull();
    const retained = [...(loadDraftState().retained ?? [])];
    expect(await remove(prepare(4))).toBe(true);
    retained.splice(4, 1);
    expect(transfer(keep)).toBeTruthy();
    expect(loadDraftState().retained).toEqual([...retained, draft]);
  });
});

const pending = { owner: { ...b, sessionId: 'new-chat' }, text: 'Unsaved text' };
const pendingId = pending.owner.sessionId;
const pendingKey = draftStorageKey(pendingId);

function fillActive(count = MAX_DRAFT_ENTRIES) {
  for (let n = Object.keys(loadDrafts()).length; n < count; n++) {
    seed({ ...peer, sessionId: 'absent-' + n }, 'Old draft ' + n);
  }
}

function oldest(editor: string | null = pendingId) {
  const item = reviewOldestActiveDraft(editor);
  if (typeof item === 'string') throw new Error('Missing active review');
  return item;
}

function prepareActive(retry?: typeof pending) {
  const removal = prepareActiveRemoval(oldest(), pendingId, retry);
  if (!removal) throw new Error('Missing active confirmation');
  return removal;
}

async function removeActive(ticket: ActiveRemoval, writer = new DraftWrites(), current = (_written: boolean) => true) {
  const done = vi.fn();
  writer.removeActive(ticket, current, done);
  await writer.pending;
  expect(done).toHaveBeenCalledOnce();
  return done.mock.calls[0][0];
}

async function typeBlocked(writer: DraftWrites) {
  const warn = vi.fn();
  const { drafts, owners } = loadDraftState();
  writer.edit(pendingId, 'First', drafts, false, warn, pending.owner, owners);
  writer.edit(pendingId, pending.text, { ...drafts, [pendingKey]: 'First' }, false, warn, pending.owner, owners);
  await writer.pending;
  expect(warn).toHaveBeenCalledOnce();
  expect(writer.unsavedFor(pendingId)).toBe(true);
  expect(writer.canRetryNew(pending)).toBe(true);
  expect(writer.canRetryNew({ ...pending, text: 'First' })).toBe(false);
}

describe('full active draft storage', () => {
  it.each(['bound', 'unbound', 'new'])('never prunes the known %s slot on ordinary typing', async kind => {
    if (kind === 'bound') seed();
    else expect(saveDrafts({ [kind === 'new' ? 'new' : key]: text })).toBe(true);
    fillActive();
    const before = wire();
    const writer = new DraftWrites();
    await typeBlocked(writer);
    expect(wire()).toBe(before);
    expect(draftSlotsFull()).toBe(true);
    expect(draftSlotsFull(pendingId)).toBe(true);
    if (kind !== 'new') expect(draftSlotsFull(id)).toBe(false);
    const existing = { ...peer, sessionId: 'absent-1' };
    const { drafts, owners } = loadDraftState();
    const warn = vi.fn();
    writer.edit(existing.sessionId, 'Revision', drafts, false, warn, existing, owners);
    await writer.pending;
    expect(warn).not.toHaveBeenCalled();
    expect(loadDrafts()).toEqual({ ...drafts, 'session:absent-1': 'Revision' });
    expect(writer.canRetryNew(pending)).toBe(true);
  });

  it('offers one immutable oldest eligible draft only while full, skipping pending and current', async () => {
    expect(saveDrafts({ new: 'Never a chat', [key]: 'Current', 'session:peer': text })).toBe(true);
    fillActive(MAX_DRAFT_ENTRIES - 1);
    expect(reviewOldestActiveDraft(id)).toBe('available');
    expect(draftSlotsFull()).toBe(false);
    fillActive();
    const before = wire();
    const review = oldest(id);
    expect(review).toEqual({ editor: id, id: 'peer', text, owner: undefined });
    expect(Object.isFrozen(review)).toBe(true);
    expect(oldest(null).id).toBe(id);
    expect(prepareActiveRemoval(review, null)).toBeNull();
    expect(prepareActiveRemoval({ ...review }, id)).toBeNull();
    expect(prepareActiveRemoval(review, id, pending)).toBeNull();
    expect(wire()).toBe(before);
    const ticket = prepareActiveRemoval(review, id);
    if (!ticket) throw new Error('No ticket');
    expect(await removeActive({ ...ticket })).toBe(false);
    expect(await removeActive(ticket)).toBe(true);
    expect(loadDrafts()).toMatchObject({ new: 'Never a chat', [key]: 'Current' });
    expect(loadDrafts()['session:peer']).toBeUndefined();
    expect(reviewOldestActiveDraft(id)).toBe('available');
    expect(await removeActive(ticket)).toBe(false);
  });

  it('preserves kept copies and swaps only the confirmed owner for the unchanged blocked editor', async () => {
    seed();
    expect(transfer(keep)).toBeTruthy();
    seed(b, 'Replacement');
    fillActive();
    const writer = new DraftWrites();
    await typeBlocked(writer);
    const before = loadDraftState();
    expect(oldest()).toEqual({ editor: pendingId, id, text: 'Replacement', owner: b });
    expect(Object.isFrozen(oldest().owner)).toBe(true);
    const supplied = { ...pending, owner: { ...pending.owner } };
    const ticket = prepareActive(supplied);
    supplied.text = 'Changed';
    supplied.owner.createdAt++;
    expect(Object.isFrozen(ticket.retry)).toBe(true);
    expect(Object.isFrozen(ticket.retry?.owner)).toBe(true);
    expect(await removeActive(ticket, writer)).toBe(true);
    expect(writer.unsavedFor(pendingId)).toBe(false);
    delete before.drafts[key];
    before.owners.delete(id);
    before.drafts[pendingKey] = pending.text;
    before.owners.set(pendingId, pending.owner);
    expect(loadDraftState()).toEqual(before);
    expect(draftSlotsFull()).toBe(true);
    expect(await removeActive(ticket, writer)).toBe(false);
  });

  it('refuses a retry for a different owner or edit, a saved editor, or an unsaved selected slot', async () => {
    seed();
    fillActive();
    const writer = new DraftWrites();
    const before = wire();
    expect(await removeActive(prepareActive(pending), writer)).toBe(false);
    await typeBlocked(writer);
    expect(await removeActive(prepareActive({ ...pending, text: 'First' }), writer)).toBe(false);
    expect(await removeActive(prepareActive({ ...pending, owner: { ...pending.owner, createdAt: 9 } }), writer)).toBe(false);
    expect(prepareActiveRemoval(oldest(), pendingId, { ...pending, text: '/side private' })).toBeNull();
    const quota = vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => { throw Error('Full'); });
    expect(await removeActive(prepareActive(pending), writer)).toBe(false);
    writer.edit(id, 'Unacknowledged', loadDrafts(), false, vi.fn(), a);
    await writer.pending;
    quota.mockRestore();
    expect(await removeActive(prepareActive(), writer)).toBe(false);
    expect(writer.unsavedFor(id)).toBe(true);
    expect(writer.canRetryNew(pending)).toBe(true);
    expect(wire()).toBe(before);
  });

  it('allows a later local edit to recover after another window explicitly frees a slot', async () => {
    fillActive();
    const writer = new DraftWrites();
    await typeBlocked(writer);
    expect(await removeActive(prepareActive())).toBe(true);
    const after = loadDrafts();
    expect(writer.unsavedFor(pendingId)).toBe(true);
    const warn = vi.fn();
    const recovered = vi.fn();
    writer.edit(pendingId, 'Next', { [pendingKey]: pending.text }, false, warn, pending.owner, undefined, recovered);
    await writer.pending;
    expect(warn).not.toHaveBeenCalled();
    expect(recovered).toHaveBeenCalledOnce();
    expect(writer.unsavedFor(pendingId)).toBe(false);
    expect(loadDrafts()).toEqual({ ...after, [pendingKey]: 'Next' });
  });

  it('does not normalize ambiguous or unavailable storage, or accept changed adjacent bytes', async () => {
    expect(reviewOldestActiveDraft(null, null)).toBe('unavailable');
    expect(draftSlotsFull(undefined, null)).toBe(false);
    seed();
    seed(peer, 'Neighbor');
    fillActive();
    const review = oldest();
    const ticket = prepareActive();
    expect(rebindSavedDraft(peer, { ...peer, workspace: '/moved' }, 'Neighbor')).toBe(true);
    const before = wire();
    expect(prepareActiveRemoval(review, pendingId)).toBeNull();
    expect(await removeActive(ticket)).toBe(false);
    expect(wire()).toBe(before);
    localStorage.setItem(DRAFTS_STORAGE_KEY, before + ' ');
    expect(reviewOldestActiveDraft(null)).toBe('unavailable');
    expect(draftSlotsFull()).toBe(false);
    expect(wire()).toBe(before + ' ');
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

  it.each(['admission', 'commit'] as const)('keeps both drafts after losing a full-slot review at %s', async point => {
    seed();
    fillActive();
    const writer = new DraftWrites();
    await typeBlocked(writer);
    const before = loadDraftState();
    const ticket = prepareActive(pending);
    const release = gate(point);
    let current = true;
    const done = removeActive(ticket, writer, () => current);
    if (point === 'commit') expect(loadDrafts()[pendingKey]).toBe(pending.text);
    current = false;
    release();
    expect(await done).toBe(false);
    expect(loadDraftState()).toEqual(before);
    expect(writer.canRetryNew(pending)).toBe(true);
    expect(await removeActive(ticket, writer)).toBe(false);
  });

  it.each(['admission', 'commit'] as const)('preserves the exact copy after losing confirmation at %s', async point => {
    seed();
    expect(transfer(keep)).toBeTruthy();
    seed(b, 'Replacement');
    seed(peer, 'Neighbor');
    const original = loadDraftState();
    const release = gate(point);
    let current = true;
    const ticket = prepare();
    const done = remove(ticket, new DraftWrites(), () => current);
    if (point === 'commit') expect(loadDraftState().retained).toBeUndefined();
    current = false;
    release();
    expect(await done).toBe(false);
    expect(loadDraftState()).toEqual(original);
    expect(await remove(ticket)).toBe(false);
  });

  it('keeps a newer wire after another window writes during removal commit', async () => {
    seed();
    expect(transfer(keep)).toBeTruthy();
    const release = gate('commit');
    const done = remove(prepare());
    const newer = JSON.stringify({
      version: 1, drafts: { [key]: 'Replacement' }, revision: 'dc-' + 'f'.repeat(32),
      owners: { [key]: { workspace: b.workspace, createdAt: b.createdAt } }, retained: [draft],
    });
    localStorage.setItem(DRAFTS_STORAGE_KEY, newer);
    release();
    expect(await done).toBe(false);
    expect(wire()).toBe(newer);
  });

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

  it.each([text, 'Second version'])('reverses a repeated keep after loss of review at commit %#', async value => {
    seed();
    expect(transfer(keep)).toBeTruthy();
    seed(a, value);
    const original = loadDraftState();
    const release = gate('commit');
    const writer = new DraftWrites();
    const done = vi.fn();
    let current = true;
    writer.transfer({ ...keep, draft: { owner: a, text: value }, reviewedVersions: [draft] }, () => current, done);
    expect(loadDrafts()).toEqual({});
    current = false;
    release();
    await writer.pending;
    expect(done).toHaveBeenCalledExactlyOnceWith(false);
    expect(loadDraftState()).toEqual(original);
  });

  it('uses a snapshot of every reviewed version at admission', async () => {
    seed();
    expect(transfer(keep)).toBeTruthy();
    seed(a, 'Second version');
    const release = gate('admission');
    const writer = new DraftWrites();
    const done = vi.fn();
    const reviewedVersions = [{ owner: { ...a }, text }];
    const next = { owner: a, text: 'Second version' };
    writer.transfer({ ...keep, draft: next, reviewedVersions }, () => true, done);
    reviewedVersions[0].text = 'Not approved';
    reviewedVersions[0].owner.workspace = '/different';
    reviewedVersions.length = 0;
    release();
    await writer.pending;
    expect(done).toHaveBeenCalledExactlyOnceWith(true);
    expect(loadDraftState().retained).toEqual([draft, next]);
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
