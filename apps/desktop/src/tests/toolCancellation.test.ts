// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import { Inspector } from '../components/Inspector';
import { ToolTimeline } from '../components/ToolTimeline';
import type { AgentEvent, MessagePart } from '../contract';
import { restoreCachedSession } from '../lib/backgroundSessions';
import { CANCELLED_TOOL_OUTCOME, type ToolStepView } from '../lib/ledger';
import { restoreTodos } from '../lib/todos';
import { timelineTargets } from '../lib/toolChange';
import { summarizeTools } from '../lib/toolSummary';
import { toolStatusLabel, toolStatusTone } from '../lib/view';
import { applyAgentEvent, followToolDiff, stateFromSnapshot } from '../lib/workbench';
import {
  NOW, SESSION_ID, SESSION_ID_2, assistantMessage, snapshot, toolCallPart, toolMessage, toolResultPart, userMessage,
} from './fixtures';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
type Completed = Extract<AgentEvent, { type: 'tool_call_completed' }>;
type Result = Extract<MessagePart, { type: 'tool_result' }>;

const prompt = userMessage('prompt', 'Run the tests');
const call = (id = 'owner') => assistantMessage(id, [toolCallPart('same', 'bash', { command: 'cargo test' })]);
const stopped: Result = {
  type: 'tool_result', call_id: 'same', name: 'bash', output: 'Stopped before completion.',
  is_error: true, cancelled: true, truncated: false,
};
const event: Completed = {
  ...stopped, type: 'tool_call_completed', message_id: 'owner', session_id: SESSION_ID,
};
const artifacts = {
  images: [{ media_type: 'image/png', name: 'withheld.png', data: 'AAAA' }],
  diff: '--- a/withheld.rs\n+++ b/withheld.rs\n@@ -1 +1 @@\n-bad\n+new\n',
};
const active = () => stateFromSnapshot(snapshot({
  messages: [prompt, call()], busy: true, running_session_ids: [SESSION_ID],
}));
const saved = (part: MessagePart) => stateFromSnapshot(snapshot({
  messages: [prompt, call(), toolMessage('result', [part])],
}));

it('keeps an explicit live cancellation distinct from a whole-turn stop and does not follow stale artifacts', () => {
  const started = applyAgentEvent(active(), {
    type: 'tool_call_started', session_id: SESSION_ID, message_id: 'owner', call_id: 'same',
    name: 'bash', arguments: { command: 'cargo test' },
  }, NOW);
  const progress = applyAgentEvent(started, {
    type: 'tool_call_progress', session_id: SESSION_ID, call_id: 'same', delta: 'Running in foreground',
  }, NOW + 100);
  const finished = applyAgentEvent(progress, { ...event, ...artifacts }, NOW + 200);
  expect(progress.turns[0].tools[0].status).toBe('running');
  expect(finished.turns[0].tools[0]).toMatchObject({
    status: 'cancelled', isError: true, output: stopped.output, progress: '', images: [], diff: null,
    startedAt: NOW, finishedAt: NOW + 200, durationMs: 200,
  });
  expect(followToolDiff(finished, { ...event, ...artifacts })).toBe(finished);
  const duplicate = applyAgentEvent(finished, {
    ...event, ...artifacts, is_error: false, cancelled: false,
  }, NOW + 240);
  const late = applyAgentEvent(duplicate, {
    type: 'tool_call_progress', session_id: SESSION_ID, call_id: 'same', delta: 'late',
  }, NOW + 250);
  const done = applyAgentEvent(late, {
    type: 'turn_finished', session_id: SESSION_ID, steps: 1, reason: 'completed',
  }, NOW + 300);
  expect(done.turns[0].status).toBe('completed');
  expect(done.turns[0].tools[0]).toMatchObject({ status: 'cancelled', images: [], diff: null, progress: '' });
  expect(applyAgentEvent(progress, { ...event, name: 'write' }).turns[0].tools[0].status).toBe('running');
  expect(applyAgentEvent(progress, { ...event, session_id: SESSION_ID_2 }).turns[0].tools[0].status).toBe('running');
});

it('recognizes only the exact native boolean with is_error true, on live and stored rows', () => {
  for (const [change, expected] of [
    [{}, 'cancelled'],
    [{ cancelled: undefined, output: 'Tool call cancelled' }, 'error'],
    [{ cancelled: false, output: 'Cancelled by user before launch' }, 'error'],
    [{ cancelled: false, is_error: false, output: 'Cancelled by user' }, 'completed'],
    [{ cancelled: 'true', output: 'Cancelled by user' }, 'error'],
    [{ cancelled: 1 }, 'error'],
    [{ cancelled: true, is_error: false }, 'error'],
  ] as const) {
    const replay = saved({ ...stopped, ...change } as Result);
    const live = applyAgentEvent(active(), { ...event, ...change } as Completed);
    for (const row of [replay.turns[0].tools[0], live.turns[0].tools[0]]) {
      expect(row.status).toBe(expected);
      expect(row.isError).toBe(expected !== 'completed');
    }
  }
  const spoofed = applyAgentEvent(active(), { ...event, ...artifacts, is_error: false });
  expect(spoofed.turns[0].tools[0]).toMatchObject({ status: 'error', diff: null, images: [] });
});

it('keeps cancellation bound to the exact request through saved, mixed, orphan and duplicate results', () => {
  const legacy = { ...toolMessage('legacy', [stopped]), role: 'user' as const };
  const repeated = stateFromSnapshot(snapshot({ messages: [
    prompt, call(), legacy, toolMessage('again', [toolResultPart('same', 'bash', 'spoof')]),
    userMessage('next', 'Again'), call('next-call'), toolMessage('next-result', [toolResultPart('same', 'bash', 'done')]),
  ] }));
  expect(repeated.turns.flatMap(turn => turn.tools.map(row => row.status))).toEqual(['cancelled', 'completed']);
  const orphan = stateFromSnapshot(snapshot({ messages: [prompt, toolMessage('solo', [{ ...stopped, ...artifacts }])] }));
  expect(orphan.turns[0].tools[0]).toMatchObject({ messageId: null, status: 'cancelled', images: [], diff: null });
  const old = applyAgentEvent(active(), { ...event, cancelled: false, is_error: false, ...artifacts });
  const durable = stateFromSnapshot(snapshot({ messages: [prompt, call(), toolMessage('result', [stopped])] }), old);
  expect(durable.turns[0].tools[0]).toMatchObject({ status: 'cancelled', diff: null, images: [] });
  expect(timelineTargets(durable.turns[0].tools[0], '/work/demo')).toEqual({});
});

it('restores a live cancellation only for its unconfirmed call and never replaces a durable result', () => {
  const running = active();
  const live = applyAgentEvent(running, event);
  const resumed = restoreCachedSession(running, [prompt, call()], live);
  expect(resumed.turns[0].tools[0].status).toBe('cancelled');
  const other = stateFromSnapshot(snapshot({
    messages: [prompt, call('different')], busy: true, running_session_ids: [SESSION_ID],
  }));
  const switched = restoreCachedSession(other, [prompt, call('different')], live);
  expect(switched.turns[0].tools[0].status).toBe('running');
  const success = toolMessage('durable', [toolResultPart('same', 'bash', 'ok')]);
  const messages = [prompt, call(), success];
  const done = stateFromSnapshot(snapshot({ messages, busy: true, running_session_ids: [SESSION_ID] }));
  expect(restoreCachedSession(done, messages, live).turns[0].tools[0].status).toBe('completed');
  const stale = applyAgentEvent(running, { ...event, cancelled: false, is_error: false, ...artifacts });
  const cancelled = [prompt, call(), toolMessage('cancelled', [stopped])];
  const replay = stateFromSnapshot(snapshot({ messages: cancelled, busy: true, running_session_ids: [SESSION_ID] }));
  expect(restoreCachedSession(replay, cancelled, stale).turns[0].tools[0])
    .toMatchObject({ status: 'cancelled', images: [], diff: null });
});

it('never restores a cancelled or malformed hidden plan as a successful update', () => {
  for (const is_error of [true, false]) {
    const history = [prompt, assistantMessage('plan', [
      toolCallPart('same', 'todowrite', { todos: [{ content: 'private task', status: 'pending' }] }),
    ]), toolMessage('result', [{ ...stopped, name: 'todowrite', is_error }])];
    expect(restoreTodos(SESSION_ID, history).todos).toEqual([]);
    const tools = stateFromSnapshot(snapshot({ messages: history })).turns[0].tools;
    expect(summarizeTools(tools)).toMatchObject({ total: 0, cancelledCount: 0, errorCount: 0 });
  }
});

it('reports separate cancellation, failure and missing outcomes in the timeline and inspector', () => {
  const { tools } = stateFromSnapshot(snapshot({ messages: [
    prompt, assistantMessage('owner', [
      toolCallPart('same', 'bash', {}), toolCallPart('failed', 'edit', {}),
      toolCallPart('missing', 'read', {}), toolCallPart('complete', 'glob', {}),
    ]), toolMessage('result', [stopped, toolResultPart('failed', 'edit', 'cancelled', true),
      toolResultPart('complete', 'glob', 'files')]),
  ] })).turns[0];
  const cancelled: ToolStepView = { ...tools[0], ...artifacts };
  const lease = new Set([cancelled]);
  expect(summarizeTools([cancelled, ...tools.slice(1)], lease)).toMatchObject({
    total: 4, errorCount: 1, cancelledCount: 1, running: false, workers: 0, diffCallId: null,
  });
  expect(toolStatusLabel(cancelled.status)).toBe('Cancelled');
  expect(toolStatusTone(cancelled.status)).toBe('warn');
  const container = document.body.appendChild(document.createElement('div'));
  const root = createRoot(container);
  const select = vi.fn();
  try {
    act(() => root.render(createElement('div', null,
      createElement(ToolTimeline, { tools: [cancelled, ...tools.slice(1)], activeLaunches: lease,
        selectedCallId: null, onSelectTool: select }),
      createElement(Inspector, { open: true, tool: cancelled, todos: [], warnings: [], diagnostics: {} }),
    )));
    const summary = container.querySelector<HTMLButtonElement>('.tool-summary-toggle')!;
    expect(summary.getAttribute('aria-expanded')).toBe('true');
    expect(summary.textContent).toContain('1 failed');
    expect(summary.textContent).toContain('1 cancelled');
    expect(summary.textContent).toContain('1 outcome unknown');
    const step = container.querySelector<HTMLElement>('.tool-step')!;
    expect(step.textContent).toContain('Cancelled');
    expect(step.querySelector('.tool-status-cancelled')).not.toBeNull();
    expect(step.querySelector('.tool-elapsed, .tool-status-error, .tool-status-completed')).toBeNull();
    act(() => step.querySelector<HTMLButtonElement>('.tool-expand')!.click());
    expect(step.querySelector('.tool-preview')?.textContent).toContain(CANCELLED_TOOL_OUTCOME);
    expect(container.querySelector('.inspector-panel')?.textContent).toContain(CANCELLED_TOOL_OUTCOME);
    expect(container.querySelector('.inspector-tool .tool-status-cancelled svg')).not.toBeNull();
    expect(container.querySelector('img,.inspector-error,.tool-view-diff')).toBeNull();
    expect(container.textContent).not.toContain('withheld');
    act(() => step.querySelector<HTMLButtonElement>('.tool-step-main')!.click());
    expect(select).toHaveBeenCalledWith('same', cancelled);
    act(() => summary.click());
    expect(summary.getAttribute('aria-expanded')).toBe('false');
    expect(summary.textContent).toContain('1 cancelled');
  } finally {
    act(() => root.unmount());
    container.remove();
  }
});
