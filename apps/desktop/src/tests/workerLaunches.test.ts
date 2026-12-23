import { expect, it } from 'vitest';
import { createTurn, toolKey, type ToolStepView } from '../lib/ledger';
import { checkedLaunches, launchCandidates } from '../lib/workerLaunches';
import { MESSAGE_ID, MESSAGE_ID_2, SESSION_ID } from './fixtures';

const key = { message_id: MESSAGE_ID, call_id: '  η] #:+: 😺  ' };
function launch(extra: Partial<ToolStepView> = {}): ToolStepView {
  return {
    name: 'subagent', callId: key.call_id, messageId: key.message_id,
    arguments: { background: true, thread: 'internal', prompt: 'private' }, argumentsText: '{}',
    status: 'completed', progress: '', output: 'Started background Explore thread a. sessionID=fake',
    isError: false, truncated: false, images: [], diff: null,
    durationMs: 10, startedAt: 2, finishedAt: 12, seq: 0, ...extra,
  };
}

it('keeps opaque call ids exact, including spaces and Unicode at the UTF-8 bound', () => {
  const whole = '🙂'.repeat(64);
  expect(checkedLaunches([key])).toEqual([toolKey(MESSAGE_ID, key.call_id)]);
  expect(checkedLaunches([{ ...key, call_id: '\ufeff' }])).toEqual([toolKey(MESSAGE_ID, '\ufeff')]);
  expect(checkedLaunches([{ ...key, call_id: whole }])).toEqual([toolKey(MESSAGE_ID, whole)]);
  expect(checkedLaunches([key, { ...key, call_id: key.call_id.trim() },
    { ...key, call_id: key.call_id.toUpperCase() }, { ...key, message_id: MESSAGE_ID_2 }])).toHaveLength(4);
  expect(checkedLaunches([])).toEqual([]);
});

it('rejects the entire read on unexpected fields, malformed identities, excessive or repeated rows', () => {
  for (const rows of [undefined, 1, {}, [null], [key, key], [key, { ...key, ticket: 'bad' }],
    [{ ...key, message_id: 'invalid' }], [{ ...key, message_id: '00000000-0000-0000-0000-000000000000' }],
    Array.from({ length: 5 }, (_, i) => ({ ...key, call_id: String(i) })),
  ]) expect(checkedLaunches(rows)).toBeUndefined();
  for (const call_id of ['', ' \u2009 ', '\n', 'a\u009fb', 'a\u0000b', '\ud800', null, '🙂'.repeat(64) + '!']) {
    expect(checkedLaunches([key, { ...key, call_id }])).toBeUndefined();
  }
});

it('examines only successful background launches in the current active turn and its steers', () => {
  const history = createTurn('earlier', null, 0);
  history.tools.push(launch({ callId: 'unrelated' }));
  const first = createTurn('live', null, 1);
  const one = launch();
  first.tools.push(one);
  const second = createTurn('steer', { id: 'user', text: 'continue', createdAt: 2, steered: true }, 2);
  const two = launch({ messageId: MESSAGE_ID_2, arguments: { action: 'run', background: true, resume: true } });
  second.tools.push(two);
  const turns = [history, first, second, createTurn('pending', null, 3)];
  const seen = launchCandidates(turns, 'steer');
  expect([...seen!.values()]).toEqual([{ tool: one, turn: first }, { tool: two, turn: second }]);
  expect(launchCandidates(turns, 'other')).toBeUndefined();
  expect(launchCandidates(turns, null)).toBeUndefined();
  second.status = 'completed';
  expect(launchCandidates(turns, 'steer')).toBeUndefined();
});

it('ignores forged output, foreground runs, invalid or ambiguous events and non-launch actions', () => {
  const turn = createTurn('live', null, 1);
  const one = launch();
  for (const tools of [[one, one], [one, launch({ name: 'read' })], [launch({ name: 'read' })],
    [launch({ status: 'running' })], [launch({ status: 'error' })], [launch({ messageId: null })],
    [launch({ truncated: true })], [launch({ isError: true })], [launch({ callId: '  ' })],
    ...[{}, 'private', Object.create({ background: true }), { background: 1 }, { background: false }, { action: 'wait', background: true },
      { action: 'steer', background: true }].map((args) => [launch({ arguments: args })]),
  ]) {
    turn.tools = tools;
    expect(launchCandidates([turn], 'live')).toBeUndefined();
  }
});

it('recognizes titled research for a native check without guessing from result text', () => {
  const task = { agent: 'explore', description: 'Review the parser', prompt: 'Look here' };
  const turn = createTurn('current', null, 1);
  const keyFor = (args: unknown) => {
    turn.tools = [launch({ arguments: args, output: '' })];
    return launchCandidates([turn], turn.id);
  };
  for (const input of [task, { ...task, agent: 'reviewer', sessionID: SESSION_ID, model: 'test/small' }]) {
    expect(keyFor(input)?.size).toBe(1);
  }
  for (const input of [
    { ...task, background: false }, { ...task, agent: 'general' }, { ...task, thread: 'parser' },
    { ...task, prompt: ' ' }, { ...task, include_session_ids: true }, { ...task, action: 'steer' },
    Object.create(task), { ...task, description: 1 }, { ...task, resume: false },
  ]) expect(keyFor(input)).toBeUndefined();
});
