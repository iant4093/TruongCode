// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import { Inspector } from '../components/Inspector';
import { ToolTimeline } from '../components/ToolTimeline';
import type { AgentEvent, MessagePart } from '../contract';
import { restoreCachedSession } from '../lib/backgroundSessions';
import { turnFeed } from '../lib/ledger';
import { COMPACT, presentTimeline } from '../lib/timelineDetail';
import { timelineTargets } from '../lib/toolChange';
import { summarizeTools } from '../lib/toolSummary';
import { applyAgentEvent, followToolDiff, stateFromSnapshot } from '../lib/workbench';
import {
  NOW, SESSION_ID, SESSION_ID_2, assistantMessage, snapshot, toolCallPart, toolMessage, userMessage,
} from './fixtures';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
type Completion = Extract<AgentEvent, { type: 'tool_call_completed' }>;
type Result = Extract<MessagePart, { type: 'tool_result' }>;
const prompt = userMessage('prompt', 'Check project');
const args = { command: 'private command' };
const call = (name = 'bash', input: unknown = args, owner = 'owner') =>
  assistantMessage(owner, [toolCallPart('run', name, input)]);
const result: Result = {
  type: 'tool_result', call_id: 'run', name: 'bash', output: 'private output\nExit code: 0',
  exit_code: 17, is_error: false, truncated: false,
};
const event: Completion = {
  ...result, type: 'tool_call_completed', message_id: 'owner', session_id: SESSION_ID,
};
const running = (message = call()) => stateFromSnapshot(snapshot({
  messages: [prompt, message], busy: true, running_session_ids: [SESSION_ID],
}));
const saved = (item = result, message = call()) => stateFromSnapshot(snapshot({
  messages: [prompt, message, toolMessage('result', [item])],
}));
const both = (overrides: Partial<Result>, owner = call()) => [
  applyAgentEvent(running(owner), { ...event, ...overrides, type: 'tool_call_completed' }).turns[0].tools[0],
  saved({ ...result, ...overrides }, owner).turns[0].tools[0],
];

it.each([0, 1, 17, 0x8000_0001, 0xffff_ffff])('binds exit %i to the exact command without changing provider success', code => {
  const raw = { ...result, exit_code: code, truncated: true };
  const before = JSON.stringify(raw);
  for (const row of both(raw, call('bash', { ...args, background: false, yield_ms: 400 }))) {
    expect(row).toMatchObject({
      status: code ? 'error' : 'completed', exitCode: code, isError: false, truncated: true, output: result.output,
    });
    expect(summarizeTools([row]).errorCount).toBe(code ? 1 : 0);
    expect(timelineTargets(row, '/work/demo')).toEqual({});
  }
  expect(JSON.stringify(raw)).toBe(before);
});

it('accepts only typed unsigned codes, never guessing from output or the tool name', () => {
  for (const value of [undefined, null, -1, 1.2, 0x1_0000_0000, '2', false, [], {}, Infinity, NaN]) {
    for (const row of both({ exit_code: value as number, output: 'Exit code: 22\ncommand failed' })) {
      expect(row.exitCode).toBeUndefined();
      expect(row.status).toBe('completed');
    }
  }
  for (const name of ['bash_wait', 'bash_output', 'read', 'Bash', 'shell']) {
    for (const row of both({ name }, call(name))) {
      expect(row.exitCode).toBeUndefined();
      expect(row.status).toBe('completed');
    }
  }
  for (const input of [{ ...args, background: true }, { ...args, background: 'false' }, {}, null]) {
    for (const row of both({}, call('bash', input))) expect(row.exitCode).toBeUndefined();
  }
  for (const cancelled of [false, true]) {
    for (const row of both({ is_error: true, cancelled })) {
      expect(row.exitCode).toBeUndefined();
      expect(row.status).toBe(cancelled ? 'cancelled' : 'error');
    }
  }
});

it('rejects missing, out-of-batch, bad-session, ambiguous and rekeyed owners and stale live updates', () => {
  const orphan = toolMessage('unowned', [result]);
  const duplicate = assistantMessage('duplicate', [call().parts[0], call().parts[0]]);
  for (const messages of [
    [prompt, orphan], [prompt, call(), userMessage('next', 'Next'), orphan],
    [prompt, call(), { ...orphan, session_id: SESSION_ID_2 }], [prompt, call('read'), orphan],
    [prompt, duplicate, orphan], [prompt, call(), assistantMessage('wrong role', [result])],
    [prompt, call(), orphan, call('bash', { command: 'replacement' })],
    [prompt, call(), orphan, assistantMessage('unowned', [])],
  ]) {
    const state = stateFromSnapshot(snapshot({ messages }));
    expect(state.turns.flatMap(turn => turn.tools).every(tool => tool.exitCode === undefined)).toBe(true);
  }
  for (const fields of [{ message_id: 'other' }, { session_id: SESSION_ID_2 }, { call_id: 'other' }, { name: 'edit' }]) {
    const ignored = applyAgentEvent(running(), { ...event, ...fields });
    expect(ignored.turns.flatMap(turn => turn.tools).every(tool => tool.exitCode === undefined)).toBe(true);
  }
  const live = applyAgentEvent(running(), event);
  const duplicateEvent = applyAgentEvent(live, { ...event, exit_code: 0, output: 'changed' });
  expect(duplicateEvent.turns[0].tools[0]).toMatchObject({ exitCode: 17, output: result.output });
  const switched = stateFromSnapshot(snapshot({ messages: [prompt, call('bash', args, 'other')] }), live);
  expect(switched.turns[0].tools[0].exitCode).toBeUndefined();
});

it('keeps repeated call ids separate between assistant steps and mixed old and new receipts', () => {
  const messages = [
    prompt, call(), toolMessage('first', [result]),
    call('bash', args, 'legacy'), toolMessage('second', [{ ...result, exit_code: undefined }]),
    call('bash', args, 'last'), toolMessage('third', [{ ...result, exit_code: 0 }]),
  ];
  const tools = stateFromSnapshot(snapshot({ messages })).turns.flatMap(turn => turn.tools);
  expect(tools.map(row => row.exitCode)).toEqual([17, undefined, 0]);
  expect(summarizeTools(tools)).toMatchObject({ total: 3, errorCount: 1 });
});

it('never follows a diff for an exited command and prefers durable results on a background return', () => {
  const completed = { ...event, diff: '--- a/src.rs\n+++ b/src.rs\n@@ -1 +1 @@\n-a\n+b' };
  const active = stateFromSnapshot(snapshot({
    messages: [prompt], busy: true, running_session_ids: [SESSION_ID],
  }));
  const started = applyAgentEvent(active, {
    type: 'tool_call_started', session_id: SESSION_ID, message_id: 'owner',
    call_id: 'run', name: 'bash', arguments: args,
  }, NOW);
  const live = applyAgentEvent(started, completed, NOW + 5);
  expect(live.turns[0].tools[0]).toMatchObject({ durationMs: 5, status: 'error', exitCode: 17 });
  expect(live.turns[0].tools[0].diff).toBeNull();
  expect(followToolDiff(live, completed).selectedToolCallId).toBeNull();
  const original = restoreCachedSession(running(), [prompt, call()], live);
  expect(original.turns[0].tools[0]).toMatchObject({ status: 'error', exitCode: 17, isError: false });
  const changed = call('bash', { command: 'other' });
  const switched = restoreCachedSession(running(changed), [prompt, changed], live);
  expect(switched.turns[0].tools[0].exitCode).toBeUndefined();
  for (const exit_code of [0, 7, undefined]) {
    const item = { ...result, exit_code, output: 'stored' };
    const messages = [prompt, call(), toolMessage('result', [item])];
    for (const board of [restoreCachedSession(saved(item), messages, live), stateFromSnapshot(snapshot({ messages }), live)]) {
      const actual = board.turns[0].tools[0];
      expect(actual.exitCode).toBe(exit_code);
      expect(actual.output).toBe('stored');
      expect(actual.diff).toBeNull();
    }
  }
});

it('keeps failed commands hidden or collapsed until chosen and distinguishes them from tool errors', () => {
  const turn = saved().turns[0];
  const tool = turn.tools[0];
  const hidden = presentTimeline(turn, turnFeed(turn), { ...COMPACT, timelineShell: 'hidden' }, null, undefined, false, false);
  expect(hidden.hidden).toBe(1);
  const container = document.body.appendChild(document.createElement('div'));
  const root = createRoot(container);
  const select = vi.fn();
  try {
    act(() => root.render(createElement(ToolTimeline, { tools: turn.tools, turn, selectedCallId: null, onSelectTool: select })));
    const toggle = container.querySelector<HTMLButtonElement>('.tool-summary-toggle')!;
    expect(toggle.getAttribute('aria-expanded')).toBe('false');
    expect(toggle.textContent).toContain('1 failed');
    expect(container.textContent).not.toContain('private');
    act(() => toggle.click());
    expect(container.querySelector('.tool-step.is-error')?.textContent).toContain('Exit 17');
    expect(container.textContent).not.toContain('private output');
    act(() => container.querySelector<HTMLButtonElement>('.tool-step-main')!.click());
    expect(select).toHaveBeenCalledWith(tool.callId, tool);
    act(() => root.render(createElement(Inspector, { open: true, tool, todos: [], warnings: [], diagnostics: {} })));
    expect(container.querySelector('.inspector-tool-head')?.textContent).toContain('Exit 17');
    expect(container.querySelector('.inspector-error')).toBeNull();
    expect(container.textContent).toContain('private output');
  } finally {
    act(() => root.unmount());
    container.remove();
  }
});
