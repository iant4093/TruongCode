import { expect, it } from 'vitest';
import { liftQueueRow, queueOffset } from '../lib/queueDrag';
import { canSteerQueued, enqueuePrompt, moveQueuedPromptTo, queueForSession, queueTarget } from '../lib/followups';
import { NOW, SESSION_ID, SESSION_ID_2 } from './fixtures';

const rows = [{ top: 2, height: 46 }, { top: 49, height: 28 }, { top: 78, height: 30 }];
it('maps pointer thresholds and keyboard positions using the real height of each queue row', () => {
  const lift = (from: number, delta: number) => liftQueueRow(rows, from, { delta });
  expect(lift(0, 14).to).toBe(0);
  expect(lift(0, 16).to).toBe(1);
  expect(lift(2, -14).to).toBe(2);
  expect(lift(2, -16).to).toBe(1);
  const down = lift(0, 1000);
  const up = lift(2, -1000);
  expect(down).toEqual(liftQueueRow(rows, 0, { to: 20 }));
  expect(up).toEqual(liftQueueRow(rows, 2, { to: -20 }));
  expect(rows.map((_r, i) => queueOffset(down, i))).toEqual([60, -47, -47]);
  expect(rows.map((_r, i) => queueOffset(up, i))).toEqual([31, 31, -76]);
  expect(queueOffset(lift(1, -50), 2)).toBe(0);
  expect(queueOffset(null, 2)).toBe(0);
});

it('moves the witnessed item once while preserving held text, quote references and other buckets', () => {
  const owner = { workspace_path: 'C:/Dev', session_id: SESSION_ID, created_at: NOW };
  const target = queueTarget(owner.workspace_path, SESSION_ID, NOW);
  const other = enqueuePrompt({}, SESSION_ID_2, 'Keep this', { id: 'a' });
  const a = enqueuePrompt(other.store, SESSION_ID, 'Move this', { typed: true, target, id: 'a' });
  const b = enqueuePrompt(a.store, SESSION_ID, 'Next', { id: 'b', target,
    overrides: { agent: null, model: null, subtask: true } });
  const c = enqueuePrompt(b.store, SESSION_ID, 'Last', { id: 'c', target, inPlace: true,
    quotes: [{ role: 'file', id: 'file', messageId: null, turnId: '', text: 'File text', detail: 'main.rs' }] });
  if (!a.ok || !b.ok || !c.ok) throw new Error('Expected a valid test queue.');
  const result = moveQueuedPromptTo(c.store, SESSION_ID, a.item, 2);
  const order = queueForSession(result, SESSION_ID);
  expect(order[0]).toBe(b.item);
  expect(order[1]).toBe(c.item);
  expect(order[2]).toBe(a.item);
  expect(canSteerQueued(order[2], owner)).toBe(true);
  expect(queueForSession(c.store, SESSION_ID)).toEqual([a.item, b.item, c.item]);
  expect(queueForSession(result, SESSION_ID_2)).toBe(queueForSession(c.store, SESSION_ID_2));
  for (const position of [2, -1, 3, NaN, Infinity, 1.5]) {
    expect(moveQueuedPromptTo(result, SESSION_ID, a.item, position)).toBe(result);
  }
  expect(moveQueuedPromptTo(result, SESSION_ID, { ...a.item }, 0)).toBe(result);
  expect(moveQueuedPromptTo(result, SESSION_ID_2, a.item, 0)).toBe(result);
  const duplicate = { ['session:' + SESSION_ID]: [a.item, b.item, { ...a.item }] };
  expect(moveQueuedPromptTo(duplicate, SESSION_ID, a.item, 1)).toBe(duplicate);
});
