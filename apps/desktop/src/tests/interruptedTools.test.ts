import { restoreCachedSession } from '../lib/backgroundSessions';
import { expect, it } from 'vitest';
import { applyAgentEvent, initialState, stateFromSessionDetail, stateFromSnapshot } from '../lib/workbench';
import { summarizeTools } from '../lib/toolSummary';
import {
  NOW, SESSION_ID, SESSION_ID_2, assistantMessage, session, snapshot, toolCallPart,
  toolMessage, toolResultPart, userMessage,
} from './fixtures';

const call = (owner: string) => assistantMessage(owner, [
  toolCallPart('same', 'bash', { command: 'echo hi' }),
]);
const messages = [userMessage('first', 'Check'), call('missing')];

it('does not leave an orphaned tool spinning after idle bootstrap or navigation', () => {
  const restored = stateFromSnapshot(snapshot({ messages, busy: false, foreground_shells: [['missing', 'same']] }));
  const opened = stateFromSessionDetail(initialState(), {
    session: session(), messages, model_id: 'claude-sonnet-4-5', mode: 'build',
    reasoning_effort: null, reasoning_variants: [], busy: false,
    running_session_id: SESSION_ID_2, running_session_ids: [SESSION_ID_2],
  });
  for (const state of [restored, opened]) {
    const tools = state.turns[0].tools;
    expect(tools).toHaveLength(1);
    expect(tools[0]).toMatchObject({
      status: 'unknown', output: '', isError: false, diff: null, images: [], progress: '',
    });
    expect(tools[0].foregroundAt).toBeUndefined();
    expect(summarizeTools(tools)).toMatchObject({ running: false, errorCount: 0 });
    expect(summarizeTools(tools).label).toContain('outcome unknown');
  }
});

it('keeps only the active batch live when the provider reuses an earlier call ID', () => {
  const history = [...messages, userMessage('second', 'Check again'), call('live')];
  const active = stateFromSnapshot(snapshot({
    messages: history, busy: true, running_session_ids: [SESSION_ID],
    foreground_shells: [['live', 'same']],
  }));
  expect(active.turns.flatMap(turn => turn.tools.map(tool => tool.status))).toEqual(['unknown', 'running']);
  expect(active.turns.at(-1)?.tools[0].progress).toBe('Running in foreground');
  const stopped = applyAgentEvent(active, {
    type: 'turn_finished', session_id: SESSION_ID, steps: 1, reason: 'cancelled',
  }, NOW);
  expect(stopped.turns.flatMap(turn => turn.tools.map(tool => tool.status))).toEqual(['unknown', 'unknown']);
  expect(active.turns.at(-1)?.tools[0].status).toBe('running');
  const recovered = stateFromSnapshot(snapshot({ messages: [
    ...history, toolMessage('result', [toolResultPart('same', 'bash', 'done')]),
  ] }), stopped);
  expect(recovered.turns.flatMap(turn => turn.tools.map(tool => tool.status))).toEqual(['unknown', 'completed']);
  expect(recovered.turns.at(-1)?.tools[0].output).toBe('done');
});

it('separates missing results from completed and failed siblings in a settled batch', () => {
  const restored = stateFromSnapshot(snapshot({messages: [
    userMessage('u', 'Check all'),
    assistantMessage('a', [
      toolCallPart('one', 'read', {}), toolCallPart('two', 'edit', {}), toolCallPart('three', 'glob', {}),
    ]),
    toolMessage('r', [toolResultPart('one', 'read', 'ok'), toolResultPart('three', 'glob', 'oops', true)]),
    call('last'),
  ], busy: true, running_session_ids: [SESSION_ID]}));
  const tools = restored.turns[0].tools;
  expect(tools.map(tool => tool.status)).toEqual(['completed', 'unknown', 'error', 'running']);
  expect(summarizeTools(tools)).toMatchObject({ running: true, errorCount: 1 });
});

it('does not transfer an unknown outcome across a fresh call identity on the same request', () => {
  const old = stateFromSnapshot(snapshot({ messages }));
  const fresh = stateFromSnapshot(snapshot({
    messages: [messages[0], call('new')], busy: true, running_session_ids: [SESSION_ID],
  }), old);
  expect(fresh.turns[0].tools[0]).toMatchObject({ messageId: 'new', status: 'running' });
});

it('keeps a hidden live projection only for the current owner and rejects stale activity after a missed finish', () => {
  const active = stateFromSnapshot(snapshot({ busy: true, messages, running_session_ids: [SESSION_ID] }));
  const idle = stateFromSnapshot(snapshot({ busy: false, messages }));
  expect(restoreCachedSession(idle, messages, active)).toBe(idle);
  expect(restoreCachedSession(idle, messages, { ...active, busy: false })).toBe(idle);
  expect(restoreCachedSession(active, messages, { ...active, workspacePath: 'elsewhere' })).toBe(active);
  const live = restoreCachedSession(active, messages, active);
  expect(live.streamingTurnId).toBeTruthy();
  expect(live.turns[0].tools[0].status).toBe('running');
  const done = applyAgentEvent(active, {
    type: 'turn_finished', session_id: SESSION_ID, steps: 1, reason: 'cancelled',
  }, NOW);
  const ended = restoreCachedSession(idle, messages, done);
  expect(ended.turns[0].tools[0].status).toBe('unknown');
  expect(ended.turns[0].status).toBe('cancelled');
  expect(ended.streamingTurnId).toBeNull();
});
