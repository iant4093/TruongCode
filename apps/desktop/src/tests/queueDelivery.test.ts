import { expect, it } from 'vitest';
import {
  allSessionPrompts, canSteerQueued, enqueuePrompt, FOLLOWUPS_STORAGE_KEY, hiddenQueueTarget,
  loadQueueStore, MAX_QUEUE_BUCKETS, parseQueueStore, queueForSession, queueStorageKey,
  replaceSavedQueues, saveQueueStore, updateQueuedPrompt, type FollowUpStorage, type QueueStore,
} from '../lib/followups';
import { acceptedDelivery, queueDelivery, writeSavedQueueChange } from '../lib/queueDelivery';
import { QueueEdits } from '../lib/queueEdits';
import { removeForUndo } from '../lib/queueUndo';

const target = { kind: 'chat', workspace: 'C:/demo work', sessionId: 'one', createdAt: 4 } as const;
const key = queueStorageKey(target.sessionId);
const overrides = { agent: 'build', model: 'local/model', subtask: true, title: 'Review' };

function memory(): FollowUpStorage {
  const data = new Map<string, string>();
  return { getItem: name => data.get(name) ?? null, setItem: (name, value) => { data.set(name, value); } };
}
function setup() {
  const disk = memory();
  const text = '> note 🐈\n\nCompare versions';
  const first = enqueuePrompt({}, 'one', text, { target, id: 'first', now: 12, overrides, inPlace: true });
  if (!first.ok) throw Error('Expected a queued prompt');
  const { item } = first;
  item.quotePreview = { offset: text.indexOf('Compare'), source: 'memory-only-path', count: 1 };
  const store = enqueuePrompt(first.store, 'one', 'Later', { target, id: 'second', now: 13 }).store;
  expect(writeSavedQueueChange({}, store, disk)).toBe(true);
  const receipt = queueDelivery(store, item, target)!;
  expect(writeSavedQueueChange(store, receipt.next, disk)).toBe(true);
  return { disk, receipt, store, item };
}

it('preserves the exact saved position and payload but grants no automatic, legacy or steer authority', () => {
  const { disk, item, receipt } = setup();
  const raw = disk.getItem(FOLLOWUPS_STORAGE_KEY)!;
  expect(raw).not.toMatch(/memory-only-path|inPlace|sending|quotePreview/);
  const rows = JSON.parse(raw).queues[key];
  expect(rows[0]).toMatchObject({ id: item.id, text: item.text, createdAt: 12, overrides });
  expect(rows[0].delivery.attempt).toMatch(/^[0-9a-f]{32}$/);
  expect(rows[0].target).toBeUndefined();
  // Simulate the preceding reader ignoring an unknown field. The row
  // still blocks unattended sends at the same place in the queue.
  delete rows[0].delivery;
  const old = parseQueueStore({ version: 1, queues: { [key]: rows } });
  expect(queueForSession(old, 'one')[0]).toEqual({ id: item.id, text: item.text, createdAt: 12, overrides });

  const loaded = loadQueueStore(disk);
  const full = allSessionPrompts(loaded, 'one');
  expect(full.map(row => row.id)).toEqual(['first', 'second']);
  expect(queueForSession(loaded, 'one').map(row => row.id)).toEqual(['second']);
  expect(full[0].sending).toBeUndefined();
  expect(full[0].delivery?.destination).toEqual(target);
  expect(new QueueEdits().defer(full)).toBe(true);
  expect(canSteerQueued(full[0], { session_id: 'one', created_at: 4, workspace_path: target.workspace })).toBe(false);
  expect(hiddenQueueTarget(full[0], 'one', {
    activeSessionId: null, activeSession: null, workspacePath: target.workspace, sessions: [],
  })).toBeUndefined();
  expect(receipt.settle(loaded, 'accepted')).toBeUndefined();
});

it('settles only the original attempt, preserving later appends, overrides and live proofs on refusal', () => {
  const { disk, receipt, item } = setup();
  const appended = enqueuePrompt(receipt.next, 'one', 'Last', { target }).store;
  expect(writeSavedQueueChange(receipt.next, appended, disk)).toBe(true);
  const rejected = receipt.settle(appended, 'rejected')!;
  expect(rejected[key][0]).toBe(item);
  expect(rejected[key][0].quotePreview).toBe(item.quotePreview);
  const accepted = receipt.settle(appended, 'accepted')!;
  expect(accepted[key].map(row => row.text)).toEqual(['Later', 'Last']);
  expect(writeSavedQueueChange(appended, accepted, disk)).toBe(true);
  expect(writeSavedQueueChange(appended, rejected, disk)).toBe(false);
  expect(loadQueueStore(disk)[key]).toEqual(accepted[key]);
  expect(acceptedDelivery(target, { session_id: 'one' })).toBe(true);
  for (const value of [{ session_id: 'two' }, { session_id: 'one', turn_id: '' }, { session_id: 'one', created_session_at: 8 },
    { session_id: 'one', created_workspace: '/other' }]) expect(acceptedDelivery(target, value)).toBe(false);
});

it('blocks an old acknowledgement during retry and preserves the hold through edits and removal undo', () => {
  const { disk, receipt } = setup();
  const held = loadQueueStore(disk);
  const original = held[key][0];
  const edited = updateQueuedPrompt(held, 'one', original.id, 'Edited', target).store;
  expect(edited[key][0].delivery).toEqual(original.delivery);
  expect(edited[key][0].target).toBeUndefined();
  const undo = removeForUndo(edited, target, original.id)!;
  const restored = undo.restore(undo.next, target)!;
  expect(new QueueEdits().paused(restored[key])).toBe(true);
  // Resending even byte-for-byte identical content must change the attempt.
  const retry = queueDelivery(held, original, target)!;
  expect(retry.pending.delivery?.attempt).not.toBe(receipt.pending.delivery?.attempt);
  expect(replaceSavedQueues(held, retry.next, disk)).toBe(true);
  expect(writeSavedQueueChange(receipt.next, receipt.settle(receipt.next, 'accepted')!, disk)).toBe(false);
  expect(receipt.settle(retry.next, 'accepted')).toBeUndefined();
  retry.pending.overrides!.agent = 'plan';
  expect(retry.settle(retry.next, 'accepted')).toBeUndefined();
});

it('never overwrites foreign queues, proceeds without storage, or evicts an uncertain item to admit a new bucket', () => {
  const { disk, receipt, store } = setup();
  expect(writeSavedQueueChange(store, receipt.next, null)).toBe(false);
  expect(writeSavedQueueChange(store, receipt.next, { getItem() { throw Error(); }, setItem() { throw Error(); } })).toBe(false);
  const foreign = enqueuePrompt(receipt.next, 'other', 'From another client').store;
  expect(saveQueueStore(foreign, disk)).toBe(true);
  expect(writeSavedQueueChange(receipt.next, store, disk)).toBe(false);
  expect(loadQueueStore(disk)['session:other'][0].text).toBe('From another client');
  let full: QueueStore = loadQueueStore(disk);
  for (let n = 2; n < MAX_QUEUE_BUCKETS; n++) full = enqueuePrompt(full, 'other-' + n, 'Later').store;
  expect(saveQueueStore(full, disk)).toBe(true);
  const evicted = enqueuePrompt(full, 'newer', 'New').store;
  expect(writeSavedQueueChange(full, evicted, disk)).toBe(false);
  expect(loadQueueStore(disk)[key][0].delivery?.attempt).toBe(receipt.pending.delivery?.attempt);
});

it('does not revive a permission from a malformed delivery or a persisted sending flag', () => {
  for (const delivery of [null, false, {}, { attempt: 'old', destination: { ...target, sessionId: 'other' } }]) {
    const input = { id: 'row', text: 'Review me', createdAt: 12, target, sending: true, delivery };
    const restored = parseQueueStore({ version: 1, queues: { [key]: [input] } });
    expect(restored[key]).toEqual([{ id: input.id, text: input.text, createdAt: 12, delivery: { attempt: 'unconfirmed' } }]);
    expect(queueForSession(restored, 'one')).toEqual([]);
    expect(new QueueEdits().paused(restored[key])).toBe(true);
  }
});
