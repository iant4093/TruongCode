import { expect, it } from 'vitest';
import type { MessageDto, TurnStopReason } from '../contract';
import { restoreCachedSession } from '../lib/backgroundSessions';
import { settledReceipt, SettledSessions } from '../lib/settledSession';
import {
  applyAgentEvent, beginOptimisticTurn, selectTool, selectedTool, stateFromSnapshot, type WorkbenchState,
} from '../lib/workbench';
import {
  NOW, SESSION_ID, assistantMessage, compactionPart, imagePart, session, snapshot, textPart,
  toolCallPart, toolMessage, toolResultPart, userMessage,
} from './fixtures';

const prompt = userMessage('question', 'Continue');
const answer = assistantMessage('reply', [textPart('Authoritative reply')]);
const stored = [prompt, answer];
const call = assistantMessage('tool-owner', [toolCallPart('call', 'read', { path: 'private-file' })]);
const result = toolMessage('result', [toolResultPart('call', 'read', 'private output')]);

function open(messages: MessageDto[] = stored, busy = false, id = SESSION_ID) {
  const owner = session({ id });
  return stateFromSnapshot(snapshot({
    session: owner, sessions: [owner], messages, busy, running_session_ids: busy ? [id] : [],
  }));
}

function finish(board: WorkbenchState, reason: TurnStopReason = 'cancelled') {
  return applyAgentEvent(board, {
    type: 'turn_finished', session_id: board.activeSessionId!, steps: 3, reason,
  }, NOW + 45);
}

it('keeps only the current saved content when reopening an idle background chat', () => {
  const old = { ...userMessage('gone', 'removed'), parts: [textPart('removed'), imagePart()] };
  const cached = finish(open([old, call, result, prompt,
    assistantMessage('intermediate', [textPart('retired'), compactionPart('obsolete')]),
    assistantMessage('reply', [textPart('previous')])], true));
  const fresh = open();
  const restored = restoreCachedSession(fresh, stored, cached);
  expect(restored.turns).toHaveLength(1);
  expect(restored.turns[0].request).toBe(fresh.turns[0].request);
  expect(restored.turns[0].blocks).toBe(fresh.turns[0].blocks);
  expect(restored.turns[0].tools).toHaveLength(0);
  expect(restored.turns[0].status).toBe('cancelled');
  expect(restored.turns[0].notices[0].text).toContain('Stopped');
  expect(JSON.stringify(restored)).not.toMatch(/removed|obsolete|private output|private-file|retired|previous/);
});

it('retains only bounded metadata, with no prompts, attachments, provider output or diagnostics', () => {
  const active = open([
    { ...prompt, parts: [textPart('private prompt'), imagePart('image/png', 'private image')] },
    call, result, answer,
  ], true);
  const failed = applyAgentEvent(active, {
    type: 'error', message: 'private error', session_id: SESSION_ID, fatal: true,
  });
  const receipt = settledReceipt(finish(failed, 'error'));
  expect(receipt).toMatchObject({ request: 'question', response: 'reply', status: 'error' });
  expect(JSON.stringify(receipt)).not.toMatch(/private|Authoritative|Fix the failing test|image\/png/);
  expect(settledReceipt(finish({ ...active, workspacePath: 'a'.repeat(4097) }))).toBeUndefined();
  expect(settledReceipt(finish(open([userMessage('b'.repeat(257), 'secret')], true)))).toBeUndefined();
  const many = open([prompt, assistantMessage('calls', Array.from({ length: 200 }, (_, i) =>
    toolCallPart('call-' + i, 'read', { path: 'private-file' })))], true);
  for (const tool of many.turns[0].tools) tool.durationMs = 42;
  expect(settledReceipt(finish(many))?.timings).toHaveLength(16);
});

it('caps recent outcomes across finished chats and consumes each one only once', () => {
  const cache = new SettledSessions();
  const boards = Array.from({ length: 21 }, (_, i) => {
    const id = 'project-chat-' + i;
    const messages = [userMessage('shared-id', 'Same text', NOW, id)];
    const reason = i % 2 ? 'cancelled' : 'max_steps';
    cache.remember(id, finish(open(messages, true, id), reason));
    return open(messages, false, id);
  });
  cache.remember('project-chat-1', finish(open([
    userMessage('shared-id', 'Same text', NOW, 'project-chat-1'),
  ], true, 'project-chat-1'), 'error'));
  boards.forEach((board, i) => {
    const next = cache.restore(board);
    if (i === 1) expect(next.turns[0].status).toBe('error');
    else if (i <= 5) expect(next).toBe(board);
    else {
      expect(next.turns[0].status).toBe(i % 2 ? 'cancelled' : 'max_steps');
      expect(next.turns[0].notices[0].text).toContain(i % 2 ? 'Stopped' : '3 steps');
      expect(next.turns[0].finishedAt).toBe(NOW + 45);
    }
    expect(cache.restore(board)).toBe(board);
  });
});

it('retires stale, ambiguous and replaced outcomes, even on returning to the original owner', () => {
  const cache = new SettledSessions();
  const idle = open();
  const ended = finish(open(stored, true));
  for (const changed of [
    open([]), open([prompt]), open([prompt, { ...answer, id: 'new' }]),
    open([{ ...prompt, id: 'other' }, answer]), open([{ ...prompt, created_at: NOW + 1 }, answer]),
    open([...stored, userMessage('next', 'Continue')]),
    open([prompt, { ...answer, session_id: 'other' }]), open([...stored, answer]),
    open(stored, true), { ...idle, workspacePath: '/work/elsewhere' },
    { ...idle, sessions: [session(), session()] },
    { ...idle, activeSession: session({ parent_id: 'foreign' }) },
    { ...idle, activeSession: session({ created_at: NOW }) },
    { ...idle, sessions: [session({ created_at: NOW })] },
  ]) {
    cache.remember(SESSION_ID, ended);
    expect(cache.restore(changed)).toBe(changed);
    expect(cache.restore(idle)).toBe(idle);
  }
  for (const changed of [
    undefined, open(stored, true), finish(open([...stored, answer], true)),
    finish(open([{ ...prompt, session_id: 'other' }, { ...answer, session_id: 'other' }], true)),
    { ...ended, activeSessionId: null }, { ...ended, sessions: [session(), session()] },
  ]) {
    cache.remember(SESSION_ID, ended);
    cache.remember(SESSION_ID, changed);
    expect(cache.restore(idle)).toBe(idle);
  }
});

it('keeps terminal state across streamed block replacement but never matches an optimistic prompt by text', () => {
  const idle = open();
  const cache = new SettledSessions();
  const stream = (board: WorkbenchState) => applyAgentEvent(board, {
    type: 'text_delta', session_id: SESSION_ID, message_id: 'reply', delta: 'private preview',
  }, NOW + 30);
  const optimistic = beginOptimisticTurn(open([]), 'Continue', NOW);
  expect(settledReceipt(finish(optimistic))).toBeUndefined();
  cache.remember(SESSION_ID, finish(open([prompt], true)));
  expect(cache.restore(idle)).toBe(idle); // a new reply replaced the unanswered prompt
  for (const active of [open([prompt], true), optimistic]) {
    const completed = finish(stream(active), 'max_steps');
    cache.remember(SESSION_ID, completed);
    const changed = open([prompt, { ...answer, id: 'other' }]);
    expect(cache.restore(changed)).toBe(changed);
    cache.remember(SESSION_ID, completed);
    const fresh = cache.restore(idle);
    expect(fresh.turns[0].status).toBe('max_steps');
    expect(fresh.turns[0].blocks).toBe(idle.turns[0].blocks);
    expect(JSON.stringify(fresh)).not.toContain('private preview');
  }
});

it('reselects only the exact visible call and only carries timing onto its saved result', () => {
  const messages = [prompt, call, result, answer];
  const cache = new SettledSessions();
  const live = selectTool(open(messages, true), 'call');
  live.turns[0].tools[0].durationMs = 41;
  live.turns[0].tools[0].diff = 'private patch';
  const receipt = finish(live);
  cache.remember(SESSION_ID, receipt);
  const updated = toolMessage('result', [toolResultPart('call', 'read', 'latest')]);
  const restored = cache.restore(open([prompt, call, updated, answer]));
  expect(selectedTool(restored)).toMatchObject({ output: 'latest', durationMs: 41, diff: null });
  for (const history of [
    [prompt, answer], [prompt, { ...call, id: 'other' }, result, answer],
    [prompt, call, { ...updated, id: 'changed' }, answer],
  ]) {
    cache.remember(SESSION_ID, receipt);
    const current = cache.restore(open(history));
    expect(selectedTool(current)).toBeNull();
    expect(current.turns[0].tools.every(tool => tool.durationMs === null)).toBe(true);
  }
});

it('keeps a saved failure over a transient background receipt without a duplicate notice', () => {
  const cache = new SettledSessions();
  for (const status of ['cancelled', 'error', 'completed'] as const) {
    cache.remember(SESSION_ID, finish(open([prompt], true), status));
    const reopened = open([{ ...prompt, prompt_failure: 'rate_limited' }]);
    const restored = cache.restore(reopened);
    expect(restored).toBe(reopened);
    expect(restored.turns[0].status).toBe('error');
    expect(restored.turns[0].notices).toEqual([
      { id: 'prompt-failure', kind: 'error', text: 'The provider rate-limited this request.' },
    ]);
  }
});
