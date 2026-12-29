import { expect, it } from 'vitest';
import {
  applyAgentEvent, stateFromSessionDetail, stateFromSnapshot, type WorkbenchState,
} from '../lib/workbench';
import { CHILD_SESSION_ID, SESSION_ID, SESSION_ID_2, session, snapshot } from './fixtures';

const parent = session();
const other = session({ id: SESSION_ID_2 });
const command = session({ id: CHILD_SESSION_ID, parent_id: parent.id });
const nested = session({ id: '44444444-4444-4444-8444-444444444444', parent_id: command.id });
const sibling = session({ id: '55555555-5555-4555-8555-555555555555', parent_id: parent.id });
const sessions = [parent, command, nested, sibling, other];
const finish = (board: WorkbenchState, session_id: string) => applyAgentEvent(board, {
  type: 'turn_finished', session_id, reason: 'completed', steps: 1,
});
const pending = (board: WorkbenchState) => board.permissions.map(request => request.session_id);

function reviewing(active = parent, runners = [parent, command, other]) {
  let board = stateFromSnapshot(snapshot({
    session: active, sessions, busy: true, running_session_id: active.id,
    running_session_ids: runners.map(row => row.id),
  }));
  for (const row of sessions) {
    board = applyAgentEvent(board, { type: 'permission_requested', request: {
      id: row.id, session_id: row.id, action: 'read', target: 'src/reviewed.ts',
    } });
  }
  return board;
}

it.each([parent, other])('retires only the finished parent subtree while viewing $id', active => {
  const board = reviewing(active);
  const settled = finish(board, SESSION_ID);
  expect(settled.busy).toBe(active === other);
  expect(settled.runningSessionIds).toEqual([command.id, other.id]);
  expect(pending(settled)).toEqual([command.id, nested.id, other.id]);
  expect(settled.permissions[0]).toBe(board.permissions[1]);
  const duplicate = finish(settled, parent.id);
  expect(duplicate.permissions).toBe(settled.permissions);
  expect(pending(finish(duplicate, command.id))).toEqual([other.id]);
});

it('does not give a finished worker’s prompt to its parent, and leaves sibling requests in order', () => {
  const settled = finish(reviewing(), command.id);
  expect(pending(settled)).toEqual([parent.id, sibling.id, other.id]);
  expect(pending(finish(settled, parent.id))).toEqual([other.id]);
});

it('observes each independent boundary even when the inner runner outlives both ancestors', () => {
  const board = reviewing(parent, [parent, command, nested, other]);
  const settled = finish(finish(board, parent.id), command.id);
  expect(pending(settled)).toEqual([nested.id, other.id]);
  expect(pending(finish(settled, nested.id))).toEqual([other.id]);
});

it.each(['collision', 'invalid stamp', 'cycle'])('does not retain an unverifiable boundary (%s)', kind => {
  const board = reviewing();
  const rows = kind === 'collision' ? [...sessions, { ...command, created_at: command.created_at + 1 }]
    : sessions.map(row => kind === 'invalid stamp' && row === command ? { ...row, created_at: 0 }
      : kind === 'cycle' && row === parent ? { ...row, parent_id: nested.id } : row);
  expect(pending(finish({ ...board, sessions: rows }, parent.id))).toEqual([other.id]);
});

it('keeps a dependent permission across a view change only while its command child remains live', () => {
  const board = reviewing();
  const open = (running: string | null) => stateFromSessionDetail(board, {
    session: other, messages: [], model_id: other.model_id, mode: 'build',
    reasoning_effort: null, reasoning_variants: [], busy: false, running_session_id: running,
    running_session_ids: running ? [running] : [],
  });
  expect(pending(open(command.id))).toEqual([command.id, nested.id]);
  expect(pending(open(null))).toEqual([]);
});
