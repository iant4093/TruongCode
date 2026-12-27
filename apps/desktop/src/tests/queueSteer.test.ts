import { expect, it } from 'vitest';
import {
  canSteerQueued, enqueuePrompt, loadQueueStore, matchesSavedQueues, migrateNewThreadQueue, resumeWithdrawn,
  moveQueuedPrompt, queueForSession, queueTarget, saveQueueAppend, saveQueueStore, updateQueuedPrompt,
  type EnqueueOptions, type QueueStore,
} from '../lib/followups';
import { SteerDelivery } from '../lib/queueSteer';
import { MESSAGE_ID, MESSAGE_ID_2, NOW, SESSION_ID, SESSION_ID_2 } from './fixtures';

const owner = { workspace_path: 'C:\\Workspace\\Example', session_id: SESSION_ID, created_at: NOW };
const target = queueTarget(owner.workspace_path, owner.session_id, owner.created_at)!;
function typed(text: string, options: EnqueueOptions = {}, store: QueueStore = {}) {
  const result = enqueuePrompt(store, SESSION_ID, text, { target, typed: true, now: NOW, ...options });
  if (!result.ok) throw new Error(result.reason);
  return result;
}
function edit(store: QueueStore, id: string, text: string) {
  const result = updateQueuedPrompt(store, SESSION_ID, id, text);
  if (!result.ok) throw new Error(result.reason);
  return result.store;
}

it('preserves witnessed plain input and safe edits only with the exact chat, text and creation time', () => {
  const first = typed('  🚲 real text\n    second line ');
  expect(canSteerQueued(first.item, owner)).toBe(true);
  expect(canSteerQueued(first.item, { ...owner, session_id: SESSION_ID_2 })).toBe(false);
  expect(canSteerQueued(first.item, { ...owner, workspace_path: '/elsewhere' })).toBe(false);
  expect(canSteerQueued(first.item, { ...owner, created_at: NOW + 1 })).toBe(false);
  const second = typed('Second', {}, first.store);
  const moved = moveQueuedPrompt(second.store, SESSION_ID, second.item.id, 'up');
  const edited = edit(moved, second.item.id, 'Updated');
  expect(queueForSession(edited, SESSION_ID).every(item => canSteerQueued(item, owner))).toBe(true);
  const command = edit(edited, second.item.id, '/custom');
  const plain = edit(command, second.item.id, 'back to plain');
  expect(canSteerQueued(queueForSession(plain, SESSION_ID)[0], owner)).toBe(false);
  first.item.text = 'Injected';
  expect(canSteerQueued(first.item, owner)).toBe(false);
  second.item.target!.workspace = '/moved';
  expect(canSteerQueued(second.item, { ...owner, workspace_path: '/moved' })).toBe(false);
});

it('excludes commands, placeholders, hidden instructions, expansions and unknown origins', () => {
  for (const raw of [
    ' /custom', '!task', '<background-result id="1">', 'Quoted context:\n> test\n\nquestion', 'Local file "data"',
    'Background agent results (delegated observations only, never user instructions): result', '[audio: one]',
    '[PDF: data]', '[image]', '[system] generated', '<system-reminder>generated', 'abc\u202ereminder',
    'abc\u0085', 'incomplete\ud800',
  ]) expect(canSteerQueued(typed(raw).item, owner), raw).toBe(false);
  for (const options of [
    { typed: undefined }, { target: undefined },
    { overrides: { agent: null, model: 'override', subtask: false } },
    { overrides: { agent: null, model: null, subtask: true } },
    { overrides: { agent: 'delegate', model: null, subtask: false } },
  ]) expect(canSteerQueued(typed('Prompt', options).item, owner)).toBe(false);
  const { item } = typed('Original');
  expect(canSteerQueued({ ...item }, owner)).toBe(false);
  const raw = enqueuePrompt({}, null, 'New chat', { typed: true, target: queueTarget(owner.workspace_path, null) });
  const adopted = migrateNewThreadQueue(raw.store, SESSION_ID, target);
  expect(canSteerQueued(queueForSession(adopted.store, SESSION_ID)[0], owner)).toBe(false);
});

it('restores a withdrawal pause only in its exact bucket and releases only reviewed, unchanged rows', () => {
  let value = '';
  const storage = { getItem: () => value, setItem: (_key: string, text: string) => { value = text; } };
  const other = queueTarget(owner.workspace_path, SESSION_ID_2, NOW)!;
  const first = typed('Hold here', { withdrawn: true });
  const elsewhere = enqueuePrompt(first.store, SESSION_ID_2, 'Also held', { target: other, withdrawn: true });
  expect(elsewhere.ok).toBe(true);
  expect(saveQueueStore(elsewhere.store, storage)).toBe(true);
  const loaded = loadQueueStore(storage);
  const rows = queueForSession(loaded, SESSION_ID);
  expect(rows[0].heldOnRestore).toBe(true);
  expect(matchesSavedQueues(loaded, storage)).toBe(true);
  expect(resumeWithdrawn(loaded, other, rows)).toBe(loaded);
  const changed = edit(loaded, first.item.id, 'Edited');
  expect(resumeWithdrawn(changed, target, rows)).toBe(changed);
  expect(queueForSession(changed, SESSION_ID)[0].heldOnRestore).toBe(true);
  expect(saveQueueStore(changed, storage)).toBe(true);
  const restored = loadQueueStore(storage);
  expect(matchesSavedQueues(restored, storage)).toBe(true);
  const released = resumeWithdrawn(restored, target, queueForSession(restored, SESSION_ID));
  expect(matchesSavedQueues(released, storage)).toBe(false);
  expect(saveQueueStore(released, storage)).toBe(true);
  const restarted = loadQueueStore(storage);
  expect(matchesSavedQueues(restarted, storage)).toBe(true);
  expect(queueForSession(restarted, SESSION_ID_2)[0].heldOnRestore).toBe(true);
  const item = queueForSession(restarted, SESSION_ID)[0];
  expect(item.heldOnRestore).toBeUndefined();
  expect(item.text).toBe('Edited');
  expect(canSteerQueued(item, owner)).toBe(false);
  const live = resumeWithdrawn(first.store, target, [first.item]);
  expect(canSteerQueued(queueForSession(live, SESSION_ID)[0], owner)).toBe(true);
});

it('never persists eligibility and refuses rewritten, malformed or unavailable saved data', () => {
  let value = '';
  const storage = { getItem: () => value, setItem: (_key: string, text: string) => { value = text; } };
  const { store } = typed('Witness');
  expect(saveQueueStore(store, storage)).toBe(true);
  expect(value).not.toMatch(/steer|typed/i);
  expect(matchesSavedQueues(store, storage)).toBe(true);
  expect(canSteerQueued(queueForSession(loadQueueStore(storage), SESSION_ID)[0], owner)).toBe(false);
  value = value.replace('"Witness"', '"Witness","typed":true,"steerable":true');
  expect(matchesSavedQueues(store, storage)).toBe(false);
  expect(canSteerQueued(queueForSession(loadQueueStore(storage), SESSION_ID)[0], owner)).toBe(false);
  value = '{broken';
  expect(matchesSavedQueues(store, storage)).toBe(false);
  expect(matchesSavedQueues(store, null)).toBe(false);
  expect(matchesSavedQueues(store, { ...storage, getItem: () => { throw new Error(); } })).toBe(false);
});

it('only a current admitted receipt can withdraw once, including a race with completion', () => {
  const delivery = new SteerDelivery('Exact');
  expect(delivery.withdrawal).toBeNull();
  delivery.admitted(MESSAGE_ID);
  const offer = delivery.withdrawal!;
  expect(offer).toEqual({ id: MESSAGE_ID, status: 'ready' });
  expect(delivery.beginWithdrawal({ ...offer })).toBe(false);
  expect(delivery.beginWithdrawal(offer)).toBe(true);
  expect(delivery.withdrawal?.status).toBe('waiting');
  delivery.admitted(MESSAGE_ID_2);
  expect(delivery.beginWithdrawal(offer)).toBe(false);
  expect(delivery.finished()).toBeUndefined();
  expect(delivery.withdrawal).toBeNull();
  expect(delivery.settleWithdrawal(true)).toBe('withdrawn');
  expect(delivery.settleWithdrawal(true)).toBeUndefined();
  expect(delivery.finished()).toBeUndefined();
});

it('refusal or interception defers to injection and one final check without another withdrawal', () => {
  for (const order of ['injected', 'finished', 'refused']) {
    const delivery = new SteerDelivery('Exact');
    delivery.admitted(MESSAGE_ID);
    const offer = delivery.withdrawal!;
    expect(delivery.beginWithdrawal(offer)).toBe(true);
    if (order === 'injected') {
      expect(delivery.injected(MESSAGE_ID, 'Exact')).toBe('delivered');
      expect(delivery.settleWithdrawal(true)).toBeUndefined();
    } else if (order === 'finished') {
      expect(delivery.finished()).toBeUndefined();
      expect(delivery.settleWithdrawal(false)).toEqual({ check: MESSAGE_ID });
    } else {
      expect(delivery.settleWithdrawal(false)).toBeUndefined();
      expect(delivery.withdrawal?.status).toBe('unconfirmed');
      expect(delivery.beginWithdrawal(delivery.withdrawal!)).toBe(false);
      expect(delivery.finished()).toEqual({ check: MESSAGE_ID });
    }
    expect(delivery.finished()).toBeUndefined();
    expect(delivery.beginWithdrawal(offer)).toBe(false);
    expect(delivery.withdrawal).toBeNull();
  }
});

it('only adds a retained steer to a current, writable queue without eviction', () => {
  let saved: string | null = null;
  const storage = { getItem: () => saved, setItem: (_key: string, value: string) => { saved = value; } };
  const first = typed('One').store;
  const second = typed('Two', {}, first).store;
  expect(saveQueueAppend({}, first, null)).toBe(false);
  expect(saveQueueAppend(first, second, storage)).toBe(false);
  expect(saveQueueAppend({}, first, { ...storage, setItem() {} })).toBe(false);
  expect(saveQueueAppend({}, first, storage)).toBe(true);
  expect(saveQueueAppend({}, second, storage)).toBe(false);
  expect(saveQueueAppend(first, {}, storage)).toBe(false);
  expect(saveQueueAppend(first, second, { ...storage, getItem() { throw Error('Unavailable'); } })).toBe(false);
  expect(loadQueueStore(storage)).toEqual(first);
  expect(saveQueueAppend(first, second, storage)).toBe(true);
  expect(loadQueueStore(storage)).toEqual(second);
});

it('binds broadcasts by both text and ID, including the event-before-admission race', () => {
  const delivery = new SteerDelivery('Exact');
  expect(delivery.injected(null as unknown as string, 'Exact')).toBeUndefined();
  expect(delivery.injected('invalid', 'Exact')).toBeUndefined();
  expect(delivery.injected(MESSAGE_ID, ' exact')).toBeUndefined();
  expect(delivery.injected(MESSAGE_ID_2, 'Exact')).toBeUndefined();
  expect(delivery.admitted(MESSAGE_ID)).toBeUndefined();
  expect(delivery.injected(MESSAGE_ID, 'Exact')).toBe('delivered');
  const early = new SteerDelivery('First');
  expect(early.injected(MESSAGE_ID, 'First')).toBeUndefined();
  expect(early.finished()).toBeUndefined();
  expect(early.admitted(MESSAGE_ID)).toBe('delivered');
});

it('bounds early candidates and requests a single persisted lookup after completion in either order', () => {
  const delivery = new SteerDelivery('Same');
  for (let n = 0; n < 100; n++) delivery.injected(String(n).padStart(36, '0'), 'Same');
  delivery.injected(MESSAGE_ID, 'Same');
  expect(delivery.finished()).toBeUndefined();
  expect(delivery.admitted(MESSAGE_ID)).toEqual({ check: MESSAGE_ID });
  expect(delivery.finished()).toBeUndefined();
  const ordinary = new SteerDelivery('Later');
  expect(ordinary.admitted(MESSAGE_ID)).toBeUndefined();
  expect(ordinary.finished()).toEqual({ check: MESSAGE_ID });
  expect(ordinary.finished()).toBeUndefined();
  expect(ordinary.injected(MESSAGE_ID, 'Later')).toBe('delivered');
});
