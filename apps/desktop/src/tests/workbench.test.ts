import { describe, expect, it } from 'vitest';
import { restoreCachedSession } from '../lib/backgroundSessions';
import type { AgentEvent, PermissionRequest, TodoItem } from '../contract';
import {
  addNotice,
  adoptSentSession,
  matchesFirstSend,
  applyAgentEvent,
  beginOptimisticTurn,
  beginSteerTurn,
  commandFailed,
  dismissAlert,
  dismissLedgerNotice,
  dismissPermission,
  initialState,
  nextReasoningVariant,
  pushAlert,
  pushLedgerNotice,
  rollbackOptimisticTurn,
  selectTool,
  selectedTool,
  setCancelling,
  setMode,
  stateFromSessionDetail,
  stateFromSnapshot,
  streamingLabel,
  type WorkbenchState,
} from '../lib/workbench';
import type { ToolStepView } from '../lib/ledger';
import {
  CHILD_SESSION_ID,
  MESSAGE_ID,
  MESSAGE_ID_2,
  NOW,
  SESSION_ID,
  SESSION_ID_2,
  assistantMessage,
  imagePart,
  model,
  session,
  snapshot,
  stepMetaPart,
  textPart,
  toolCallPart,
  toolMessage,
  toolResultPart,
  userMessage,
} from './fixtures';

const DIFF = ['--- a/src/lib.rs', '+++ b/src/lib.rs', '@@ -1 +1 @@', '-old', '+new', ''].join('\n');

const USAGE = {
  input_tokens: 100,
  output_tokens: 20,
  cache_read_tokens: 10,
  cache_write_tokens: 5,
};

function baseState(): WorkbenchState {
  return stateFromSnapshot(
    snapshot({ messages: [], sessions: [session()], session: session() }),
    undefined,
    { fresh: true },
  );
}

function apply(
  state: WorkbenchState,
  event: AgentEvent,
  now: number = NOW,
): WorkbenchState {
  return applyAgentEvent(state, event, now);
}

function textDelta(delta: string, messageId = MESSAGE_ID, sessionId = SESSION_ID): AgentEvent {
  return { type: 'text_delta', session_id: sessionId, message_id: messageId, delta };
}

function reasoningDelta(delta: string, messageId = MESSAGE_ID, sessionId = SESSION_ID): AgentEvent {
  return { type: 'reasoning_delta', session_id: sessionId, message_id: messageId, delta };
}

function started(
  callId: string,
  name: string,
  args: unknown,
  messageId = MESSAGE_ID,
  sessionId = SESSION_ID,
): AgentEvent {
  return {
    type: 'tool_call_started',
    session_id: sessionId,
    message_id: messageId,
    call_id: callId,
    name,
    arguments: args,
  };
}

function completed(
  callId: string,
  name: string,
  output: string,
  options: { isError?: boolean; truncated?: boolean; diff?: string; messageId?: string } = {},
): AgentEvent {
  return {
    type: 'tool_call_completed',
    session_id: SESSION_ID,
    message_id: options.messageId ?? MESSAGE_ID,
    call_id: callId,
    name,
    output,
    is_error: options.isError ?? false,
    truncated: options.truncated ?? false,
    ...(options.diff === undefined ? {} : { diff: options.diff }),
  };
}

function stepFinished(step: number, usage = USAGE, cost = 0.01, messageId = MESSAGE_ID): AgentEvent {
  return {
    type: 'step_finished',
    session_id: SESSION_ID,
    message_id: messageId,
    step,
    model_id: 'claude-sonnet-4-5',
    usage,
    cost_usd: cost,
  };
}

function finished(reason: 'completed' | 'max_steps' | 'cancelled' | 'error', steps = 1): AgentEvent {
  return { type: 'turn_finished', session_id: SESSION_ID, steps, reason };
}

function permission(overrides: Partial<PermissionRequest> = {}): PermissionRequest {
  return {
    id: 'req-1',
    session_id: SESSION_ID,
    action: 'shell',
    target: 'cargo test --workspace',
    description: 'Run the test suite',
    ...overrides,
  };
}

describe('optimistic send lifecycle', () => {
  it('adds a streaming request card and marks the workbench busy', () => {
    const state = beginOptimisticTurn(baseState(), 'Fix the failing test', NOW);
    expect(state.busy).toBe(true);
    expect(state.cancelling).toBe(false);
    expect(state.turns).toHaveLength(1);
    expect(state.turns[0]).toMatchObject({
      status: 'streaming',
      request: { id: null, text: 'Fix the failing test', createdAt: NOW },
      blocks: [],
      tools: [],
    });
    expect(state.streamingTurnId).toBe(state.turns[0].id);
  });

  it('rolls back an optimistic turn when send_prompt rejects', () => {
    const sending = beginOptimisticTurn(baseState(), 'Nope', NOW);
    const rolledBack = rollbackOptimisticTurn(sending, sending.turns[0].id);
    expect(rolledBack.turns).toEqual([]);
    expect(rolledBack.busy).toBe(false);
    expect(rolledBack.streamingTurnId).toBeNull();
  });

  it('carries staged images on the optimistic request only when present', () => {
    const withImages = beginOptimisticTurn(baseState(), '', NOW, [
      { media_type: 'image/png', name: 'red.png', data: 'iVBORw0KGgo=' },
    ]);
    expect(withImages.turns[0].request).toEqual({
      id: null,
      text: '',
      createdAt: NOW,
      images: [{ media_type: 'image/png', name: 'red.png', data: 'iVBORw0KGgo=' }],
    });
    expect(withImages.busy).toBe(true);

    const textOnly = beginOptimisticTurn(baseState(), 'hello', NOW);
    expect(textOnly.turns[0].request).toEqual({ id: null, text: 'hello', createdAt: NOW });
    expect('images' in (textOnly.turns[0].request ?? {})).toBe(false);
  });

  it('rebuilds request images from a resynced snapshot for image-only user turns', () => {
    const message = {
      ...userMessage('u1', ''),
      parts: [imagePart('image/png', 'iVBORw0KGgo=', 'red.png')],
    };
    const state = stateFromSnapshot(
      snapshot({
        messages: [message, assistantMessage(MESSAGE_ID, [textPart('A red square.')])],
      }),
      undefined,
      { fresh: true },
    );
    expect(state.turns).toHaveLength(1);
    expect(state.turns[0].request).toEqual({
      id: 'u1',
      text: '',
      createdAt: NOW,
      images: [{ media_type: 'image/png', data: 'iVBORw0KGgo=', name: 'red.png' }],
    });
    expect(state.turns[0].blocks.map((block) => block.kind)).toEqual(['text']);
  });

  it('requires every observed owner to agree with a first-send creation time', () => {
    const board = initialState();
    const receipt = { session_id: SESSION_ID, created_workspace: '/work/demo', created_session_at: NOW };
    const event: AgentEvent = {
      type: 'session_created', session_id: SESSION_ID, parent_id: null, title: 'Saved',
      workspace_path: '/work/demo', mode: 'build', model_id: 'test', created_at: NOW,
    };
    const old = session({ created_at: NOW - 1 });
    expect(matchesFirstSend(receipt, board, [])).toBe(true);
    expect(matchesFirstSend(receipt, board, [event], NOW)).toBe(true);
    expect(matchesFirstSend(receipt, board, [event], NOW + 1)).toBe(false);
    expect(matchesFirstSend(receipt, board, [event, { ...event, created_at: NOW + 1 }])).toBe(false);
    expect(matchesFirstSend(receipt, board, [{ ...event, workspace_path: '/other' }])).toBe(false);
    expect(matchesFirstSend(receipt, board, [{ ...event, parent_id: SESSION_ID_2 }])).toBe(false);
    expect(matchesFirstSend(receipt, { ...board, activeSession: old }, [])).toBe(false);
    expect(matchesFirstSend(receipt, { ...board, sessions: [old] }, [])).toBe(false);
    expect(matchesFirstSend(receipt, { ...board, sessions: [{ ...old, id: SESSION_ID_2 }] }, [])).toBe(true);
    for (const created_session_at of [NaN, -1, 3.5, 2 ** 53, null, '123']) {
      expect(matchesFirstSend({ ...receipt, created_session_at: created_session_at as number }, board, [])).toBe(false);
    }
    const legacy = { session_id: SESSION_ID, created_workspace: '/work/demo' };
    expect(matchesFirstSend(legacy, board, [])).toBe(true);
    expect(matchesFirstSend(legacy, board, [event])).toBe(true);
    expect(matchesFirstSend(legacy, board, [event], NOW + 1)).toBe(false);
    expect(matchesFirstSend(legacy, { ...board, sessions: [{ ...old, parent_id: SESSION_ID_2 }] }, [])).toBe(false);
    const adopted = adoptSentSession(board, SESSION_ID, receipt.created_session_at);
    expect(adopted.activeSession?.created_at).toBe(NOW);
    expect(applyAgentEvent(adopted, event).activeSession?.created_at).toBe(NOW);
  });

  it('adopts the session returned by send_prompt only when none is active', () => {
    const empty = initialState();
    const adopted = adoptSentSession(empty, SESSION_ID, NOW);
    expect(adopted.activeSessionId).toBe(SESSION_ID);
    expect(adopted.activeSession).toMatchObject({
      id: SESSION_ID,
      title: '',
      mode: 'build',
      model_id: '',
    });
    expect(adopted.sessions.map((entry) => entry.id)).toEqual([SESSION_ID]);

    const switched = adoptSentSession(
      stateFromSnapshot(snapshot({ session: session({ id: SESSION_ID_2 }), sessions: [session({ id: SESSION_ID_2 })] })),
      SESSION_ID,
    );
    expect(switched.activeSessionId).toBe(SESSION_ID_2);
  });
});

describe('session_created / session_updated events', () => {
  it('adds and adopts a top-level session created on demand', () => {
    const empty = stateFromSnapshot(snapshot({ session: null, sessions: [] }));
    const state = apply(empty, {
      type: 'session_created',
      session_id: SESSION_ID,
      parent_id: null,
      title: '',
      workspace_path: '/work/demo',
      mode: 'plan',
      model_id: 'claude-haiku-4-5',
      created_at: NOW,
    });
    expect(state.activeSessionId).toBe(SESSION_ID);
    expect(state.activeSession).toMatchObject({ id: SESSION_ID, mode: 'plan' });
    expect(state.mode).toBe('plan');
    expect(state.modelId).toBe('claude-haiku-4-5');
    expect(state.sessions.map((entry) => entry.id)).toEqual([SESSION_ID]);
  });

  it('lists subagent child sessions nested under their parent without switching to them', () => {
    let state = baseState();
    state = apply(state, {
      type: 'session_created',
      session_id: CHILD_SESSION_ID,
      parent_id: SESSION_ID,
      title: '',
      workspace_path: '/work/demo',
      mode: 'explore',
      model_id: 'claude-sonnet-4-5',
      created_at: NOW,
    });
    expect(state.activeSessionId).toBe(SESSION_ID);
    expect(state.mode).toBe('build');
    // Newest-first storage order puts the freshly created child first; the
    // rail nests it under its parent with `layoutSessions`.
    expect(state.sessions.map((entry) => [entry.id, entry.parent_id, entry.mode])).toEqual([
      [CHILD_SESSION_ID, SESSION_ID, 'explore'],
      [SESSION_ID, null, 'build'],
    ]);
    // Child events must not leak into the active transcript.
    state = apply(state, textDelta('child private thought', MESSAGE_ID, CHILD_SESSION_ID));
    expect(state.turns).toEqual([]);
  });

  it('retains reviewed fork ownership through a late creation event without adopting a stale row', () => {
    const fork = session({ id: SESSION_ID_2, title: 'Renamed', fork_origin: {
      session_id: SESSION_ID, boundary: { type: 'before', message_id: MESSAGE_ID }, copied_messages: 0,
    } });
    const late = {
      type: 'session_created', session_id: fork.id, parent_id: null, title: 'Original',
      workspace_path: '/work/demo', mode: 'build', model_id: fork.model_id, created_at: fork.created_at,
    } as const;
    const sessions = [session(), fork];
    for (const row of [fork, session(), null]) {
      const opened = stateFromSnapshot(snapshot({ session: row, sessions }));
      const after = apply(opened, late);
      expect(after.sessions.find(item => item.id === fork.id)).toEqual(fork);
      expect(after.activeSession).toEqual(opened.activeSession);
    }
    const other = stateFromSnapshot(snapshot({ sessions }));
    for (const event of [{ ...late, created_at: NOW }, { ...late, parent_id: SESSION_ID }]) {
      const replaced = apply(other, event);
      expect(replaced.sessions.find(item => item.id === fork.id)?.fork_origin).toBeFalsy();
      const visible = apply(stateFromSnapshot(snapshot({ session: fork, sessions })), event);
      expect(visible.activeSession?.fork_origin).toBeFalsy();
    }
    expect(apply(other, { ...late, workspace_path: '/other' })).toBe(other);
  });

  it('updates titles live from session_updated and moves the thread to the top', () => {
    let state = stateFromSnapshot(
      snapshot({
        session: session({ id: SESSION_ID, updated_at: 1_000 }),
        sessions: [
          session({ id: SESSION_ID, updated_at: 1_000, title: '' }),
          session({ id: SESSION_ID_2, updated_at: 2_000, title: 'Other' }),
        ],
      }),
    );
    state = apply(state, {
      type: 'session_updated',
      session_id: SESSION_ID,
      title: '  Fix the ledger  ',
      updated_at: 3_000,
    });
    expect(state.activeSession?.title).toBe('Fix the ledger');
    expect(state.sessions[0]).toMatchObject({ id: SESSION_ID, title: 'Fix the ledger', updated_at: 3_000 });
    expect(state.sessions[1].id).toBe(SESSION_ID_2);
  });

  it('ignores blank title updates but still bumps updated_at', () => {
    let state = baseState();
    state = apply(state, { type: 'session_updated', session_id: SESSION_ID, title: '   ', updated_at: NOW + 5 });
    expect(state.activeSession?.title).toBe('Fix the failing test');
    expect(state.activeSession?.updated_at).toBe(NOW + 5);
  });

  it('keeps the last confirmed title and order over delayed, malformed or duplicate revisions', () => {
    const state = baseState();
    const event = {
      type: 'session_updated', session_id: SESSION_ID, title: 'Confirmed', updated_at: NOW,
    } as const;
    const renamed = apply(state, event);
    const newer = session({ id: SESSION_ID_2, title: 'Other', updated_at: NOW + 1 });
    const listed = { ...renamed, sessions: [newer, ...renamed.sessions] };
    for (const updated_at of [NOW - 1, NaN, -1, 1.5 + NOW, Infinity, 2 ** 53, String(NOW + 10), null]) {
      expect(apply(listed, { ...event, updated_at: updated_at as number, title: 'Late' })).toBe(listed);
    }
    expect(apply(listed, event)).toBe(listed);
    expect(apply(listed, { ...event, title: 5 as unknown as string, updated_at: NOW + 5 })).toBe(listed);
    const sameTime = apply(listed, { ...event, title: 'Compatible tie' });
    expect(sameTime.activeSession?.title).toBe('Compatible tie');
    const moved = apply(sameTime, { ...event, title: undefined, updated_at: NOW + 2 });
    expect(moved.sessions[0]).toMatchObject({ id: SESSION_ID, title: 'Compatible tie', updated_at: NOW + 2 });
    expect(apply(moved, { ...event, title: 'Earlier rename' })).toBe(moved);
    const unlisted = { ...moved, sessions: [] };
    expect(apply(unlisted, event)).toBe(unlisted);
    expect(apply(unlisted, { ...event, updated_at: NOW + 3 }).activeSession?.title).toBe('Confirmed');
  });

  it('accepts a delayed generated first title without moving a chat backwards or crossing a new owner', () => {
    const blank = session({ title: '', created_at: NOW - 30, updated_at: NOW + 1 });
    const state = stateFromSnapshot(snapshot({ session: blank, sessions: [blank] }));
    const event = {
      type: 'session_updated', session_id: blank.id, title: 'Initial title', updated_at: NOW,
    } as const;
    expect(apply(state, { ...event, updated_at: blank.created_at - 1 })).toBe(state);
    const named = apply(state, event);
    expect(named.activeSession).toEqual({ ...blank, title: event.title });
    expect(named.sessions).toEqual([named.activeSession]);
    const created = {
      type: 'session_created', session_id: blank.id, title: '', created_at: blank.created_at,
      parent_id: null, mode: blank.mode, model_id: blank.model_id, workspace_path: state.workspacePath,
    } as const;
    expect(apply(named, created)).toBe(named);
    const latest = { ...event, updated_at: NOW + 3 };
    for (const other of [
      { ...state, sessions: [blank, blank] },
      { ...state, sessions: [{ ...blank, parent_id: SESSION_ID_2 }] },
      { ...state, sessions: [{ ...blank, created_at: blank.created_at + 2 }] },
      { ...state, activeSessionId: SESSION_ID_2 },
    ]) expect(apply(other, latest)).toBe(other);
    for (const current of [
      { ...state, activeSession: { ...blank, title: 'Newer', updated_at: NOW + 5 } },
      { ...state, sessions: [{ ...blank, title: 'Newer', updated_at: NOW + 5 }] },
    ]) expect(apply(current, latest)).toBe(current);
  });

  it('retains only newer same-owner title metadata over a late refresh or open', () => {
    const old = session({ title: 'Old', updated_at: NOW });
    const latest = { ...old, title: 'Renamed', updated_at: NOW + 2 };
    const other = session({ id: SESSION_ID_2, title: 'Current' });
    const viewing = stateFromSnapshot(snapshot({ session: other, sessions: [latest, other] }));
    const row = { ...old, mode: 'plan' as const, model_id: 'model-at-open' };
    const detail = { session: row, messages: [], model_id: row.model_id, mode: row.mode, busy: false,
      reasoning_effort: null, reasoning_variants: [], running_session_id: null };
    const opened = stateFromSessionDetail(viewing, detail);
    expect(opened.activeSession).toEqual({ ...row, title: latest.title, updated_at: latest.updated_at });
    expect(opened.sessions[0]).toEqual(opened.activeSession);
    const snap = snapshot({ session: row, sessions: [row, other] });
    expect(stateFromSnapshot(snap, viewing).activeSession).toEqual(opened.activeSession);
    expect(stateFromSnapshot(snap, viewing, { fresh: true }).activeSession).toEqual(row);
    expect(stateFromSnapshot({ ...snap, workspace_path: '/work/elsewhere' }, viewing).activeSession).toEqual(row);
    for (const changed of [
      { ...row, created_at: old.created_at + 1 }, { ...row, parent_id: SESSION_ID_2 },
      { ...row, updated_at: NOW + 4 }, { ...row, updated_at: latest.updated_at },
    ]) expect(stateFromSessionDetail(viewing, { ...detail, session: changed }).activeSession).toEqual(changed);
  });
});

describe('streaming text and reasoning', () => {
  it('accumulates deltas keyed by message id and preserves block order', () => {
    let state = beginOptimisticTurn(baseState(), 'Explain', NOW);
    state = apply(state, reasoningDelta('Think '), NOW + 1);
    state = apply(state, reasoningDelta('hard.', MESSAGE_ID), NOW + 2);
    state = apply(state, textDelta('Hello'), NOW + 3);
    state = apply(state, textDelta(' world'), NOW + 4);
    // A second message's text starts a new block instead of appending.
    state = apply(state, textDelta('Second message.', MESSAGE_ID_2), NOW + 5);
    state = apply(state, textDelta(' More.', MESSAGE_ID_2), NOW + 6);

    const turn = state.turns[0];
    expect(turn.blocks.map((block) => block.kind)).toEqual(['reasoning', 'text', 'text']);
    expect(turn.blocks[0]).toMatchObject({ messageId: MESSAGE_ID, text: 'Think hard.' });
    expect(turn.blocks[1]).toMatchObject({ messageId: MESSAGE_ID, text: 'Hello world' });
    expect(turn.blocks[2]).toMatchObject({ messageId: MESSAGE_ID_2, text: 'Second message. More.' });
    expect(turn.sequence).toBe(3);
  });

  it('creates a new block when the same message switches between text and reasoning', () => {
    let state = beginOptimisticTurn(baseState(), 'Interleaved', NOW);
    state = apply(state, textDelta('first'), NOW + 1);
    state = apply(state, reasoningDelta('pause'), NOW + 2);
    state = apply(state, textDelta('second'), NOW + 3);
    const [turn] = state.turns;
    expect(turn.blocks.map((block) => block.kind)).toEqual(['text', 'reasoning', 'text']);
    expect(turn.blocks.map((block) => (block.kind === 'text' ? block.text : ''))).toEqual([
      'first',
      '',
      'second',
    ]);
  });

  it('ignores stale events from another session or late deltas after the turn ended', () => {
    let state = beginOptimisticTurn(baseState(), 'Explain', NOW);
    const before = state;
    state = apply(state, textDelta('wrong session', MESSAGE_ID, SESSION_ID_2));
    expect(state).toBe(before);
    state = apply(state, finished('completed', 1), NOW + 5);
    const afterFinish = state;
    state = apply(state, textDelta('late delta'), NOW + 6);
    expect(state).toBe(afterFinish);
  });
});

describe('tool call timeline', () => {
  it('tracks start, progress, completion, duration and diff keyed by call id', () => {
    let state = beginOptimisticTurn(baseState(), 'Edit a file', NOW);
    state = apply(
      state,
      started('call_1', 'edit', { path: 'src/lib.rs', old_string: 'a', new_string: 'b' }),
      NOW + 10,
    );
    state = apply(
      state,
      { type: 'tool_call_progress', session_id: SESSION_ID, call_id: 'call_1', delta: 'working' },
      NOW + 15,
    );
    state = apply(state, completed('call_1', 'edit', 'Edited src/lib.rs', { diff: DIFF }), NOW + 40);

    const tool = state.turns[0].tools[0];
    expect(tool).toMatchObject({
      callId: 'call_1',
      messageId: MESSAGE_ID,
      name: 'edit',
      status: 'completed',
      output: 'Edited src/lib.rs',
      isError: false,
      truncated: false,
      diff: DIFF,
      durationMs: 30,
      startedAt: NOW + 10,
      finishedAt: NOW + 40,
      progress: '',
    });
    expect(tool.arguments).toEqual({ path: 'src/lib.rs', old_string: 'a', new_string: 'b' });
    expect(tool.argumentsText).toContain('"path": "src/lib.rs"');
    expect(tool.seq).toBe(0);
  });

  it('records error results, truncation and an unknown-completion fallback card', () => {
    let state = beginOptimisticTurn(baseState(), 'Run', NOW);
    state = apply(state, started('call_err', 'bash', { command: 'false' }), NOW);
    state = apply(
      state,
      completed('call_err', 'bash', 'exit status 1', { isError: true, truncated: true }),
      NOW + 5,
    );
    state = apply(
      state,
      completed('call_ghost', 'read', 'orphan output', { diff: '\n', messageId: MESSAGE_ID_2 }),
      NOW + 9,
    );
    const tools = state.turns[0].tools;
    expect(tools[0]).toMatchObject({
      status: 'error',
      isError: true,
      truncated: true,
      output: 'exit status 1',
      durationMs: 5,
    });
    expect(tools[1]).toMatchObject({
      callId: 'call_ghost',
      name: 'read',
      status: 'completed',
      output: 'orphan output',
      diff: '\n',
      durationMs: null,
    });
  });

  it('deduplicates duplicate starts for a call id and ignores progress for unknown/complete calls', () => {
    let state = beginOptimisticTurn(baseState(), 'Run', NOW);
    state = apply(state, started('call_1', 'read', { path: 'a' }), NOW);
    state = apply(state, started('call_1', 'read', { path: 'b' }), NOW + 1);
    expect(state.turns[0].tools).toHaveLength(1);
    expect(state.turns[0].tools[0].arguments).toEqual({ path: 'b' });
    state = apply(
      state,
      { type: 'tool_call_progress', session_id: SESSION_ID, call_id: 'nope', delta: 'x' },
      NOW + 2,
    );
    expect(state.turns[0].tools[0].progress).toBe('');
    state = apply(
      state,
      { type: 'tool_call_progress', session_id: SESSION_ID, call_id: 'call_1', delta: 'partial' },
      NOW + 3,
    );
    expect(state.turns[0].tools[0].progress).toBe('partial');
    state = apply(state, completed('call_1', 'read', 'done'), NOW + 4);
    state = apply(
      state,
      { type: 'tool_call_progress', session_id: SESSION_ID, call_id: 'call_1', delta: 'late' },
      NOW + 5,
    );
    expect(state.turns[0].tools[0].progress).toBe('');
    expect(state.turns[0].tools[0].output).toBe('done');
  });

  it('interleaves prose and tool strips in event order', () => {
    let state = beginOptimisticTurn(baseState(), 'Fix it', NOW);
    const third = 'cccccccc-cccc-4ccc-8ccc-cccccccccccc';
    state = apply(state, textDelta('Let me look.'), NOW + 1);
    state = apply(state, started('call_read', 'read', { path: 'tests/a.rs' }), NOW + 2);
    state = apply(state, completed('call_read', 'read', 'test source'), NOW + 3);
    // Each provider step streams under its own assistant message id.
    state = apply(state, textDelta('Now editing.', MESSAGE_ID_2), NOW + 4);
    state = apply(
      state,
      started('call_edit', 'edit', { path: 'src/a.rs' }, MESSAGE_ID_2),
      NOW + 5,
    );
    state = apply(
      state,
      completed('call_edit', 'edit', 'Edited', { diff: DIFF, messageId: MESSAGE_ID_2 }),
      NOW + 6,
    );
    state = apply(state, textDelta('Done.', third), NOW + 7);

    const feed = state.turns[0];
    expect(feed.blocks.map((block) => (block.kind === 'text' ? block.text : ''))).toEqual([
      'Let me look.',
      'Now editing.',
      'Done.',
    ]);
    expect(feed.tools.map((tool) => tool.name)).toEqual(['read', 'edit']);
    expect(feed.tools.map((tool) => tool.seq)).toEqual([1, 3]);
    expect(feed.blocks.map((block) => block.seq)).toEqual([0, 2, 4]);
  });
});

describe('a foreground stream across another session’s refresh', () => {
  const request = 'cccccccc-cccc-4ccc-8ccc-cccccccccccc';
  const result = 'dddddddd-dddd-4ddd-8ddd-dddddddddddd';
  const run = 'eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee';
  const step = assistantMessage(MESSAGE_ID, [
    textPart('Same words'), toolCallPart('a', 'read', { path: 'src/a.ts' }),
    toolCallPart('b', 'read', { path: 'src/b.ts' }), stepMetaPart({ cost_usd: 0.01 }),
  ]);
  const prompt = userMessage(request, 'Check these');
  const results = toolMessage(result, [toolResultPart('a', 'read', 'One'), toolResultPart('b', 'read', 'Two')]);
  const messages = [prompt, step, results];
  const current = snapshot({ busy: true, running_session_id: SESSION_ID, running_session_ids: [SESSION_ID],
    steer_turn_id: run, messages });
  const initial = () => stateFromSnapshot({ ...current, running_session_ids: [SESSION_ID, SESSION_ID_2] });
  const live = () => apply(initial(), textDelta('Same words', MESSAGE_ID_2));

  it('keeps the exact missing step over repeated refreshes and uses the authoritative result once saved', () => {
    let board = apply(initial(), reasoningDelta('Inspecting', MESSAGE_ID_2));
    board = apply(board, textDelta('Same words', MESSAGE_ID_2));
    const tail = board.turns[0].blocks.at(-1);
    board = stateFromSnapshot(current, board);
    board = stateFromSnapshot(current, board);
    expect(board.runningSessionIds).toEqual([SESSION_ID]);
    expect(board.turns[0].blocks.at(-1)).toBe(tail);
    board = apply(board, textDelta(' continued', MESSAGE_ID_2));
    expect(board.turns[0].blocks.map(block => [block.kind, 'text' in block && block.text, block.seq])).toEqual([
      ['text', 'Same words', 0], ['reasoning', 'Inspecting', 3], ['text', 'Same words continued', 4],
    ]);
    expect(board.turns[0].tools.map(tool => [tool.resultId, tool.callId, tool.seq])).toEqual([
      [result, 'a', 1], [result, 'b', 2],
    ]);
    expect(board.turns[0].sequence).toBe(5);
    const saved = { ...current, messages: [...messages, assistantMessage(MESSAGE_ID_2, [textPart('Server text')])] };
    const authoritative = stateFromSnapshot(saved, board);
    expect(authoritative.turns[0].blocks.map(block => 'text' in block && block.text)).toEqual(['Same words', 'Server text']);
    expect(stateFromSnapshot(current, authoritative).turns[0].blocks).toHaveLength(1);
    expect(stateFromSnapshot({ ...current, busy: false, running_session_ids: [] }, board).turns[0].blocks).toHaveLength(1);
  });

  it('retains the original live step after a tab round trip without borrowing a hidden chat’s text', () => {
    const board = live();
    const reopened = restoreCachedSession(initial(), messages, board);
    const refreshed = stateFromSnapshot(current, reopened);
    expect(refreshed.turns[0].blocks.at(-1)).toBe(board.turns[0].blocks.at(-1));
    const other = stateFromSnapshot({ ...current, workspace_path: '/another' });
    expect(restoreCachedSession(other, messages, board)).toBe(other);
    expect(stateFromSnapshot(current, other).turns[0].blocks).toHaveLength(1);
  });

  it('carries a confirmed optimistic prompt into its exact stored step and never doubles its tools', () => {
    const base = stateFromSnapshot(snapshot({ steer_turn_id: null }));
    let board = beginOptimisticTurn(base, 'Check these', NOW);
    board = { ...board, steering: initial().steering };
    board = apply(board, textDelta('Same words'));
    for (const [id, text] of [['a', 'One'], ['b', 'Two']]) {
      board = apply(board, started(id, 'read', { path: 'src/' + id + '.ts' }));
      board = apply(board, completed(id, 'read', text));
    }
    board = apply(board, stepFinished(1));
    board = apply(board, textDelta('Uncommitted', MESSAGE_ID_2));
    const optimistic = { request: board.turns[0].request!, sending: false };
    const restored = stateFromSnapshot(current, board, { optimistic });
    expect(restored.turns[0].request?.id).toBe(request);
    expect(restored.turns[0].blocks[1]).toMatchObject({ messageId: MESSAGE_ID_2, text: 'Uncommitted' });
    expect(restored.turns[0].tools.map(tool => tool.resultId)).toEqual([result, result]);
    expect(stateFromSnapshot(current, board).turns[0].blocks).toHaveLength(1);
  });

  it('never recovers a suffix after replacement, ambiguity, stale delivery or a change in the stored prefix', () => {
    const board = live();
    const invalid = [
      { workspace_path: '/another' }, { session: session({ created_at: NOW + 1 }) },
      { agent: 'alternate' }, { mode: 'plan' as const }, { sessions: [session(), session()] },
      { session: session({ model_id: 'different' }) }, { running_session_ids: [SESSION_ID, SESSION_ID] },
      { session: session({ parent_id: SESSION_ID_2 }) }, { running_session_ids: [SESSION_ID_2] },
      { steer_turn_id: SESSION_ID_2 }, { steer_turn_id: null }, { steer_turn_id: undefined },
      { messages: [userMessage(request, 'A replacement'), step, results] },
      { messages: [userMessage(request, 'Check these', NOW + 5), step, results] },
      { messages: [prompt, { ...step, id: '' }, results] },
      { messages: [prompt, step, { ...results, id: MESSAGE_ID }] },
      { messages: [prompt, step, { ...results, id: MESSAGE_ID_2 }] },
      { messages: [prompt, step, { ...results, session_id: SESSION_ID_2 }] },
      { messages: [prompt, { ...step, parts: [textPart('Changed'), ...step.parts.slice(1)] }, results] },
      { messages: [prompt, step, toolMessage(result, [toolResultPart('a', 'read', 'Changed'), results.parts[1]])] },
      { messages: [prompt] }, { messages: [...messages, userMessage(SESSION_ID_2, 'Check these')] },
    ];
    for (const change of invalid) {
      const restored = stateFromSnapshot({ ...current, ...change }, board);
      expect(restored.turns.flatMap(turn => turn.blocks), JSON.stringify(change)).not.toContainEqual(
        expect.objectContaining({ messageId: MESSAGE_ID_2 }),
      );
    }
    for (const options of [{ fresh: true }, { resetTodos: true }]) {
      expect(stateFromSnapshot(current, board, options).turns[0].blocks).toHaveLength(1);
    }
    for (const stale of [
      apply(board, stepFinished(2, USAGE, 0.01, MESSAGE_ID_2)),
      apply(board, finished('cancelled')), { ...board, cancelling: true },
      apply(initial(), textDelta('Missing', '')), apply(initial(), textDelta('Reused', result)),
      apply(board, textDelta('Unrelated', SESSION_ID_2)),
    ]) expect(stateFromSnapshot(current, stale).turns[0].blocks).toHaveLength(1);
  });
});

describe('usage telemetry and turn_finished states', () => {
  it('sums step usage and cost and tracks the highest step number', () => {
    let state = beginOptimisticTurn(baseState(), 'Run twice', NOW);
    state = apply(state, stepFinished(1, USAGE, 0.01), NOW + 10);
    state = apply(
      state,
      stepFinished(
        2,
        { input_tokens: 50, output_tokens: 10, cache_read_tokens: 0, cache_write_tokens: 0 },
        0.02,
      ),
      NOW + 20,
    );
    const turn = state.turns[0];
    expect(turn.steps).toBe(2);
    expect(turn.usage).toEqual({
      inputTokens: 150,
      outputTokens: 30,
      cacheReadTokens: 10,
      cacheWriteTokens: 5,
      costUsd: 0.03,
    });
  });

  it.each([
    ['completed', null, 'Turn complete.'],
    ['max_steps', 'warning', 'Stopped at the step limit after 2 steps.'],
    ['cancelled', 'warning', 'Stopped — partial transcript kept.'],
    ['error', 'error', 'Turn ended with an error — see the transcript above.'],
  ] as const)(
    'applies distinct %s stop state and only abnormal notices',
    (reason, kind, text) => {
      let state = beginOptimisticTurn(baseState(), 'Do it', NOW);
      state = apply(state, textDelta('partial'), NOW + 1);
      state = apply(state, finished(reason, 2), NOW + 5);
      const turn = state.turns[0];
      expect(turn.status).toBe(reason);
      expect(turn.finishedAt).toBe(NOW + 5);
      expect(turn.steps).toBe(2);
      if (kind === null) {
        // Normal completion: no green banner cluttering the transcript, but
        // the screen-reader announcement still reports completion.
        expect(turn.notices).toEqual([]);
      } else {
        expect(turn.notices).toHaveLength(1);
        expect(turn.notices[0]).toMatchObject({ kind, text });
      }
      expect(state.busy).toBe(false);
      expect(state.cancelling).toBe(false);
      expect(state.streamingTurnId).toBeNull();
      expect(state.announcement).toBe(text);
    },
  );

  it('clears pending permissions on turn_finished and records a ledger notice when no turn exists', () => {
    let state = baseState();
    state = apply(state, { type: 'permission_requested', request: permission() });
    expect(state.permissions).toHaveLength(1);
    state = apply(state, finished('cancelled', 0), NOW + 5);
    expect(state.permissions).toEqual([]);
    expect(state.ledgerNotices.at(-1)).toMatchObject({
      kind: 'warning',
      text: 'Stopped — partial transcript kept.',
    });
  });

  it('cancellation sets cancelling and the streaming label says Stopping…', () => {
    let state = beginOptimisticTurn(baseState(), 'Do it', NOW);
    expect(streamingLabel(state)).toBe('Waiting for the first token…');
    state = apply(state, textDelta('partial'), NOW + 1);
    expect(streamingLabel(state)).toBe('Responding…');
    state = setCancelling(state, true);
    expect(streamingLabel(state)).toBe('Stopping…');
    state = apply(state, finished('cancelled', 1), NOW + 5);
    expect(state.cancelling).toBe(false);
    expect(streamingLabel(state)).toBe('');
  });

  it('uses active agents only ahead of the waiting placeholder, below primary progress and alerts', () => {
    let state = beginOptimisticTurn(baseState(), 'Do it', NOW);
    expect(streamingLabel(state, 1)).toBe('1 agent running');
    expect(streamingLabel(state, 3)).toBe('3 agents running');
    expect(streamingLabel({ ...state, retryStatus: 'Retry soon' }, 2)).toBe('Retry soon');
    state = apply(state, reasoningDelta('thinking'), NOW + 1);
    expect(streamingLabel(state, 1)).toBe('Thinking…');
    state = apply(state, started('call_1', 'bash', { command: 'cargo test' }), NOW + 2);
    expect(streamingLabel(state, 1)).toBe('Running bash…');
    state = apply(state, completed('call_1', 'bash', 'ok'), NOW + 3);
    state = apply(state, textDelta('answer'), NOW + 4);
    expect(streamingLabel(state, 2)).toBe('Responding…');
    expect(streamingLabel(setCancelling(state, true), 2)).toBe('Stopping…');
    expect(streamingLabel(baseState(), 1)).toBe('');
  });

  it('derives streaming labels for reasoning and running tools', () => {
    let state = beginOptimisticTurn(baseState(), 'Do it', NOW);
    state = apply(state, reasoningDelta('thinking'), NOW + 1);
    expect(streamingLabel(state)).toBe('Thinking…');
    state = apply(state, started('call_1', 'bash', { command: 'cargo test' }), NOW + 2);
    expect(streamingLabel(state)).toBe('Running bash…');
    state = apply(state, completed('call_1', 'bash', 'ok'), NOW + 3);
    state = apply(state, textDelta('answer'), NOW + 4);
    expect(streamingLabel(state)).toBe('Responding…');
  });
});

describe('errors, alerts and ledger notices', () => {
  it('renders a fatal error both as a banner and inline in the active turn', () => {
    let state = beginOptimisticTurn(baseState(), 'Do it', NOW);
    state = apply(
      state,
      { type: 'error', session_id: SESSION_ID, message: 'provider exploded', fatal: true },
      NOW + 1,
    );
    expect(state.alerts).toHaveLength(1);
    expect(state.alerts[0]).toMatchObject({ kind: 'error', text: 'provider exploded' });
    expect(state.turns[0].notices[0]).toMatchObject({ kind: 'error', text: 'provider exploded' });
    expect(state.announcement).toBe('Error: provider exploded');
  });

  it('renders a non-fatal error inline only', () => {
    let state = beginOptimisticTurn(baseState(), 'Do it', NOW);
    state = apply(
      state,
      { type: 'error', session_id: SESSION_ID, message: 'MCP skipped', fatal: false },
      NOW + 1,
    );
    expect(state.alerts).toEqual([]);
    expect(state.turns[0].notices[0]).toMatchObject({ kind: 'warning', text: 'MCP skipped' });
  });

  it('accepts global errors and ignores errors for other sessions', () => {
    let state = beginOptimisticTurn(baseState(), 'Do it', NOW);
    state = apply(state, { type: 'error', session_id: SESSION_ID_2, message: 'other', fatal: true });
    expect(state.turns[0].notices).toEqual([]);
    expect(state.alerts).toEqual([]);
    state = apply(state, { type: 'error', session_id: null, message: 'global oops', fatal: true });
    expect(state.alerts[0].text).toBe('global oops');
    expect(state.turns[0].notices[0].text).toBe('global oops');
  });

  it('shows command rejections as banner plus ledger notice and can dismiss them', () => {
    let state = commandFailed(baseState(), 'prompt cannot be empty');
    expect(state.alerts).toHaveLength(1);
    expect(state.ledgerNotices).toHaveLength(1);
    expect(state.ledgerNotices[0]).toMatchObject({ kind: 'error', text: 'prompt cannot be empty' });
    state = dismissAlert(state, state.alerts[0].id);
    state = dismissLedgerNotice(state, state.ledgerNotices[0].id);
    expect(state.alerts).toEqual([]);
    expect(state.ledgerNotices).toEqual([]);
  });

  it('dismisses unknown ids without changing state', () => {
    const state = baseState();
    expect(dismissAlert(state, 'nope')).toBe(state);
    expect(dismissLedgerNotice(state, 'nope')).toBe(state);
    expect(dismissPermission(state, 'nope')).toBe(state);
  });
});

describe('permission queue', () => {
  it('queues requests FIFO, deduplicates ids and dismisses on permission_resolved', () => {
    let state = beginOptimisticTurn(baseState(), 'Run things', NOW);
    const first = permission();
    const second = permission({ id: 'req-2', action: 'edit', target: 'src/a.rs' });
    state = apply(state, { type: 'permission_requested', request: first });
    state = apply(state, { type: 'permission_requested', request: first });
    expect(state.announcement).toBe('Permission requested: Shell cargo test --workspace');
    state = apply(state, { type: 'permission_requested', request: second });
    expect(state.permissions.map((entry) => entry.id)).toEqual(['req-1', 'req-2']);

    state = apply(state, { type: 'permission_resolved', request_id: 'req-1', decision: 'allow' });
    expect(state.permissions.map((entry) => entry.id)).toEqual(['req-2']);
    expect(state.announcement).toBe('Permission allowed once.');
    expect(state.turns[0].notices.at(-1)).toMatchObject({
      kind: 'info',
      text: 'Allowed once — Shell · cargo test --workspace',
    });

    state = apply(state, {
      type: 'permission_resolved',
      request_id: 'req-2',
      decision: 'allow_always',
    });
    expect(state.permissions).toEqual([]);
    expect(state.turns[0].notices.at(-1)).toMatchObject({
      kind: 'info',
      text: 'Always allowed — Edit · src/a.rs',
    });
    expect(state.announcement).toBe('Permission always allowed.');
  });

  it('records a denied warning notice and ignores unknown resolutions', () => {
    let state = beginOptimisticTurn(baseState(), 'Run', NOW);
    state = apply(state, {
      type: 'permission_requested',
      request: permission({ action: 'webfetch', target: 'https://example.com' }),
    });
    state = apply(state, { type: 'permission_resolved', request_id: 'req-1', decision: 'deny' });
    expect(state.turns[0].notices.at(-1)).toMatchObject({
      kind: 'warning',
      text: 'Denied — Web fetch · https://example.com',
    });
    const before = state;
    state = apply(state, { type: 'permission_resolved', request_id: 'ghost', decision: 'deny' });
    expect(state.turns[0].notices).toEqual(before.turns[0].notices);
    expect(state.announcement).toBe('Permission denied.');
  });

  it('dismisses one queued request by id', () => {
    let state = baseState();
    state = apply(state, { type: 'permission_requested', request: permission() });
    state = apply(state, { type: 'permission_requested', request: permission({ id: 'req-2' }) });
    state = dismissPermission(state, 'req-1');
    expect(state.permissions.map((entry) => entry.id)).toEqual(['req-2']);
  });
});

describe('todos, diagnostics and compaction events', () => {
  it('stores todo lists and per-path diagnostics from events', () => {
    let state = beginOptimisticTurn(baseState(), 'Plan', NOW);
    const todos: TodoItem[] = [
      { id: '1', content: 'Read tests', status: 'completed' },
      { id: '2', content: 'Fix code', status: 'in_progress' },
    ];
    state = apply(state, { type: 'todo_list_updated', session_id: SESSION_ID, todos });
    expect(state.todos).toEqual(todos);
    const diagnostics = [
      { path: 'src/a.rs', line: 3, column: 1, severity: 'error' as const, message: 'mismatch' },
    ];
    state = apply(state, {
      type: 'diagnostics_updated',
      session_id: SESSION_ID,
      path: 'src/a.rs',
      diagnostics,
    });
    expect(state.diagnostics['src/a.rs']).toEqual(diagnostics);
    state = apply(state, {
      type: 'diagnostics_updated',
      session_id: SESSION_ID,
      path: 'src/a.rs',
      diagnostics: [],
    });
    expect(state.diagnostics['src/a.rs']).toEqual([]);
  });

  it('never retargets a diagnostic to another project, replacement session or idle draft', () => {
    const event: AgentEvent = {
      type: 'diagnostics_updated', session_id: SESSION_ID, path: 'src/lib.rs',
      diagnostics: [{ path: 'src/lib.rs', line: 2, column: 1, severity: 'error', message: 'unexpected' }],
    };
    const current = apply(baseState(), event);
    expect(current.diagnostics['src/lib.rs']).toHaveLength(1);
    expect(stateFromSnapshot(snapshot(), current).diagnostics).toBe(current.diagnostics);
    for (const next of [
      snapshot({ workspace_path: '/work/other' }),
      snapshot({ session: session({ id: SESSION_ID_2 }) }),
      snapshot({ session: session({ created_at: NOW + 1 }) }),
      snapshot({ session: null, sessions: [] }),
    ]) expect(stateFromSnapshot(next, current).diagnostics).toEqual({});
    const draft = stateFromSnapshot(snapshot({ session: null, sessions: [] }));
    expect(apply(draft, event)).toBe(draft);
  });

  it('appends a compaction block in the current turn', () => {
    let state = beginOptimisticTurn(baseState(), 'Long task', NOW);
    state = apply(state, textDelta('first part'), NOW + 1);
    state = apply(
      state,
      {
        type: 'context_compacted',
        session_id: SESSION_ID,
        summary: 'Earlier work summarized.',
        compacted_up_to_message_id: 'u1',
      },
      NOW + 2,
    );
    state = apply(state, textDelta('second part', MESSAGE_ID_2), NOW + 3);
    expect(state.turns[0].blocks.map((block) => block.kind)).toEqual([
      'text',
      'compaction',
      'text',
    ]);
    expect(state.turns[0].blocks[1]).toMatchObject({ summary: 'Earlier work summarized.' });
  });
});

describe('snapshot resync', () => {
  const run = 'abcde123-abcd-4111-8111-fedcba654321';
  const repeat = 'Repeat me';
  const prefix = [userMessage(MESSAGE_ID, repeat), assistantMessage(MESSAGE_ID_2, [textPart('Prior')])];
  const inFlight = () => {
    const opened = stateFromSnapshot(snapshot({ messages: prefix, steer_turn_id: null }));
    const pending = beginOptimisticTurn(opened, repeat, NOW);
    const live = apply(pending, textDelta('Part', 'live-answer'));
    return {
      ...live, steering: { kind: 'active' as const, model: live.modelId, agent: live.agent, mode: live.mode,
        turn: { workspace_path: live.workspacePath, session_id: SESSION_ID, created_at: session().created_at, turn_id: run } },
    };
  };
  const active = () => snapshot({
    busy: true, running_session_ids: [SESSION_ID], running_session_id: SESSION_ID,
    steer_turn_id: run, messages: prefix,
  });

  it('refreshes the running list without retaining a second copy of an admitted, repeated request', () => {
    const live = inFlight();
    const row = live.turns.at(-1)!;
    const optimistic = { request: row.request!, sending: false };
    const kept = stateFromSnapshot(active(), live, { optimistic });
    expect(kept.turns[1]).toBe(row);
    expect(kept.streamingTurnId).toBe(row.id);
    expect(kept.steering).toBe(live.steering);
    const next = { ...active(), messages: [...prefix, userMessage('saved', repeat)] };
    const admitted = stateFromSnapshot(next, kept, { optimistic });
    expect(admitted.turns.map(turn => turn.request?.id)).toEqual([MESSAGE_ID, 'saved']);
    expect(admitted.turns[1].blocks).toEqual(row.blocks);
    expect(admitted.streamingTurnId).toBe('turn-saved');
    const again = stateFromSnapshot(next, admitted);
    expect(again.turns).toHaveLength(2);
    expect(again.turns[1].blocks).toEqual(row.blocks);
  });

  it.each(['same request', 'different request', 'recreated', 'changed prefix'])(
    'uses authoritative user rows after a run change, even with %s', reason => {
      const live = inFlight();
      const optimistic = { request: live.turns.at(-1)!.request!, sending: false };
      const next = active();
      const text = reason === 'different request' ? 'Other prompt' : repeat;
      next.messages = [...prefix, userMessage('saved', text)];
      if (reason === 'same request') next.steer_turn_id = MESSAGE_ID_2;
      if (reason === 'recreated') next.session = session({ created_at: NOW + 1 });
      if (reason === 'changed prefix') next.messages[0] = userMessage(MESSAGE_ID, 'Replaced');
      const restored = stateFromSnapshot(next, live, { optimistic });
      expect(restored.turns[1].request).toMatchObject({ id: 'saved', text });
      expect(restored.turns[1].blocks).toEqual([]);
      expect(restored.streamingTurnId).toBe('turn-saved');
    });

  it.each(['fresh', 'rewind', 'different run', 'other workspace', 'recycled', 'unconfirmed', 'completed', 'ambiguous', 'duplicate owner'])(
    'does not restore an unverified tail on %s', reason => {
      const live: WorkbenchState = inFlight();
      const optimistic = { request: live.turns.at(-1)!.request!, sending: false };
      const next = active();
      if (reason === 'different run') next.steer_turn_id = MESSAGE_ID_2;
      if (reason === 'other workspace') next.workspace_path = '/other';
      if (reason === 'recycled') optimistic.request = { ...optimistic.request };
      if (reason === 'unconfirmed') live.steering = null;
      if (reason === 'completed') live.busy = false;
      if (reason === 'duplicate owner') next.sessions = [session(), session()];
      if (reason === 'ambiguous') next.messages = [...prefix, { ...prefix[1], role: 'system' }];
      const restored = stateFromSnapshot(next, live, {
        optimistic, fresh: reason === 'fresh', resetTodos: reason === 'rewind',
      });
      expect(restored.turns.map(turn => turn.request?.id)).toEqual([MESSAGE_ID]);
      expect(restored.streamingTurnId).not.toBe(live.streamingTurnId);
    });

  it('rebuilds a completed turn from persisted messages without duplicating content', () => {
    let live = beginOptimisticTurn(baseState(), 'Fix it', NOW);
    live = apply(live, textDelta('Hello'), NOW + 10);
    live = apply(live, started('c1', 'edit', { path: 'src/lib.rs' }), NOW + 20);
    live = apply(live, completed('c1', 'edit', 'Edited', { diff: DIFF }), NOW + 50);
    live = apply(live, stepFinished(1, USAGE, 0.01), NOW + 60);
    live = apply(live, textDelta('Done.', MESSAGE_ID_2), NOW + 70);
    live = apply(live, finished('completed', 1), NOW + 80);

    const persisted = [
      userMessage('u1', 'Fix it'),
      assistantMessage(MESSAGE_ID, [
        textPart('Hello'),
        toolCallPart('c1', 'edit', { path: 'src/lib.rs' }),
        stepMetaPart({ ...USAGE, cost_usd: 0.01 }),
      ]),
      toolMessage('t1', [toolResultPart('c1', 'edit', 'Edited')]),
      assistantMessage(MESSAGE_ID_2, [textPart('Done.')]),
    ];
    const resynced = stateFromSnapshot(
      snapshot({ messages: persisted, sessions: [session()], session: session() }),
      live,
    );

    expect(resynced.turns).toHaveLength(1);
    const turn = resynced.turns[0];
    expect(turn.id).toBe('turn-u1');
    expect(turn.request).toEqual({ id: 'u1', text: 'Fix it', createdAt: NOW });
    expect(turn.blocks.map((block) => (block.kind === 'text' ? block.text : ''))).toEqual([
      'Hello',
      'Done.',
    ]);
    expect(turn.tools).toHaveLength(1);
    expect(turn.tools[0]).toMatchObject({
      callId: 'c1',
      status: 'completed',
      output: 'Edited',
      diff: DIFF,
      durationMs: 30,
    });
    expect(turn.usage).toEqual({
      inputTokens: 100,
      outputTokens: 20,
      cacheReadTokens: 10,
      cacheWriteTokens: 5,
      costUsd: 0.01,
    });
    expect(turn.steps).toBe(1);
    expect(turn.status).toBe('completed');
    // Normal completed turns carry no transcript notice/banner across resync.
    expect(turn.notices).toEqual([]);
    expect(resynced.busy).toBe(false);
    expect(resynced.streamingTurnId).toBeNull();
  });

  it('carries stop notices for cancelled and max_steps turns across resync', () => {
    let live = beginOptimisticTurn(baseState(), 'Stop me', NOW);
    live = apply(live, textDelta('partial'), NOW + 1);
    live = apply(live, finished('cancelled', 1), NOW + 2);
    const resynced = stateFromSnapshot(
      snapshot({
        messages: [
          userMessage('u1', 'Stop me'),
          assistantMessage(MESSAGE_ID, [textPart('partial')]),
        ],
      }),
      live,
    );
    expect(resynced.turns[0].status).toBe('cancelled');
    expect(resynced.turns[0].notices.map((notice) => notice.text)).toEqual([
      'Stopped — partial transcript kept.',
    ]);
    // A second resync (e.g. window focus) must stay idempotent.
    const again = stateFromSnapshot(snapshot({ messages: [userMessage('u1', 'Stop me'), assistantMessage(MESSAGE_ID, [textPart('partial')])] }), resynced);
    expect(again.turns[0].notices).toHaveLength(1);
    expect(again.turns[0].status).toBe('cancelled');
  });

  it('re-attaches a mid-turn resync to the rebuilt turn so deltas do not duplicate it', () => {
    let live = beginOptimisticTurn(baseState(), 'Fix it', NOW);
    live = apply(live, textDelta('Hel'), NOW + 1);

    const resynced = stateFromSnapshot(
      snapshot({
        busy: true,
        messages: [
          userMessage('u1', 'Fix it'),
          assistantMessage(MESSAGE_ID, [textPart('Hel')]),
        ],
        sessions: [session()],
        session: session(),
      }),
      live,
    );
    expect(resynced.turns).toHaveLength(1);
    expect(resynced.turns[0].id).toBe('turn-u1');
    expect(resynced.turns[0].status).toBe('streaming');
    expect(resynced.streamingTurnId).toBe('turn-u1');
    expect(resynced.busy).toBe(true);

    const continued = apply(resynced, textDelta('lo'), NOW + 2);
    expect(continued.turns).toHaveLength(1);
    expect(continued.turns[0].blocks[0]).toMatchObject({
      kind: 'text',
      text: 'Hello',
      messageId: MESSAGE_ID,
    });
  });

  it('keeps todos, diagnostics, alerts, notices and selected tool on a same-session resync', () => {
    let live = beginOptimisticTurn(baseState(), 'Fix it', NOW);
    live = apply(live, started('c1', 'edit', { path: 'src/lib.rs' }), NOW + 1);
    live = apply(live, completed('c1', 'edit', 'Edited', { diff: DIFF }), NOW + 2);
    live = apply(live, {
      type: 'todo_list_updated',
      session_id: SESSION_ID,
      todos: [{ id: '1', content: 'Fix code', status: 'in_progress' }],
    });
    live = apply(live, {
      type: 'diagnostics_updated',
      session_id: SESSION_ID,
      path: 'src/lib.rs',
      diagnostics: [{ path: 'src/lib.rs', line: 1, column: 1, severity: 'warning', message: 'w' }],
    });
    live = pushAlert(live, 'info', 'heads up');
    live = pushLedgerNotice(live, 'info', 'noted');
    live = selectTool(live, 'c1');
    expect(selectedTool(live)?.callId).toBe('c1');
    live = apply(live, finished('completed', 1), NOW + 3);

    const resynced = stateFromSnapshot(
      snapshot({
        messages: [
          userMessage('u1', 'Fix it'),
          assistantMessage(MESSAGE_ID, [toolCallPart('c1', 'edit', { path: 'src/lib.rs' })]),
          toolMessage('t1', [toolResultPart('c1', 'edit', 'Edited')]),
        ],
      }),
      live,
    );
    expect(resynced.todos).toHaveLength(1);
    expect(resynced.diagnostics['src/lib.rs']).toHaveLength(1);
    expect(resynced.alerts.map((alert) => alert.text)).toEqual(['heads up']);
    expect(resynced.ledgerNotices.map((notice) => notice.text)).toEqual(['noted']);
    expect(resynced.selectedToolCallId).toBe('c1');
    expect(resynced.turns[0].tools[0].diff).toBe(DIFF);
  });

  it('clears transient extras on a fresh snapshot and maps workspace/model/mode fields', () => {
    let live = beginOptimisticTurn(baseState(), 'Fix it', NOW);
    live = apply(live, {
      type: 'todo_list_updated',
      session_id: SESSION_ID,
      todos: [{ id: '1', content: 'x', status: 'pending' }],
    });
    live = pushAlert(live, 'error', 'old alert');
    live = pushLedgerNotice(live, 'error', 'old notice');
    live = selectTool(live, 'c1');

    const fresh = stateFromSnapshot(
      snapshot({
        workspace_path: '/work/other',
        model_id: 'gpt-4.1',
        mode: 'plan',
        session: session({ id: SESSION_ID_2, title: 'Other', mode: 'plan' }),
        sessions: [session({ id: SESSION_ID_2, title: 'Other', updated_at: NOW })],
        messages: [userMessage('u9', 'Hi', NOW, SESSION_ID_2)],
        models: [model({ id: 'gpt-4.1' })],
        warnings: ['MCP server `demo` was skipped'],
      }),
      live,
      { fresh: true },
    );
    expect(fresh.workspacePath).toBe('/work/other');
    expect(fresh.modelId).toBe('gpt-4.1');
    expect(fresh.mode).toBe('plan');
    expect(fresh.activeSessionId).toBe(SESSION_ID_2);
    expect(fresh.warnings).toEqual(['MCP server `demo` was skipped']);
    expect(fresh.models).toEqual([model({ id: 'gpt-4.1' })]);
    expect(fresh.turns).toHaveLength(1);
    expect(fresh.turns[0].request?.text).toBe('Hi');
    expect(fresh.todos).toEqual([]);
    expect(fresh.diagnostics).toEqual({});
    expect(fresh.alerts).toEqual([]);
    expect(fresh.ledgerNotices).toEqual([]);
    expect(fresh.selectedToolCallId).toBeNull();
    expect(fresh.permissions).toEqual([]);
  });

  it('drops a selection that no longer exists after resync', () => {
    let live = selectTool(baseState(), 'does-not-exist');
    live = stateFromSnapshot(
      snapshot({ messages: [userMessage('u1', 'Hi'), assistantMessage(MESSAGE_ID, [textPart('Hello')])] }),
      live,
    );
    expect(live.selectedToolCallId).toBeNull();
  });
});

describe('session detail hydration', () => {
  it('replaces transcript/session/mode/model and closes overlays on load_session', () => {
    let state = beginOptimisticTurn(baseState(), 'Pending', NOW);
    state = apply(state, textDelta('streaming'), NOW + 1);
    state = apply(state, { type: 'permission_requested', request: permission() });
    state = apply(state, {
      type: 'todo_list_updated',
      session_id: SESSION_ID,
      todos: [{ id: '1', content: 'x', status: 'pending' }],
    });
    state = apply(state, {
      type: 'diagnostics_updated',
      session_id: SESSION_ID,
      path: 'a.rs',
      diagnostics: [],
    });
    state = commandFailed(state, 'previous failure');
    state = setMode(state, 'plan');
    state = selectTool(state, 'missing');

    const detail = {
      session: session({
        id: SESSION_ID_2,
        title: 'Older thread',
        mode: 'build',
        model_id: 'claude-haiku-4-5',
        updated_at: NOW - 100,
      }),
      messages: [
        userMessage('u1', 'Old prompt', NOW - 500, SESSION_ID_2),
        assistantMessage(MESSAGE_ID, [textPart('Old answer')], NOW - 400, SESSION_ID_2),
      ],
      model_id: 'claude-haiku-4-5',
      mode: 'build' as const,
      reasoning_effort: 'high' as const,
      reasoning_variants: [{ id: 'default' as const, label: 'Default' }],
      busy: false,
      running_session_id: null,
    };
    const loaded = stateFromSessionDetail(state, detail);
    expect(loaded.activeSessionId).toBe(SESSION_ID_2);
    expect(loaded.activeSession?.title).toBe('Older thread');
    expect(loaded.mode).toBe('build');
    expect(loaded.modelId).toBe('claude-haiku-4-5');
    expect(loaded.reasoningEffort).toBe('high');
    expect(loaded.reasoningVariants).toEqual([{ id: 'default', label: 'Default' }]);
    expect(loaded.busy).toBe(false);
    expect(loaded.streamingTurnId).toBeNull();
    expect(loaded.turns).toHaveLength(1);
    expect(loaded.turns[0].request?.text).toBe('Old prompt');
    expect(loaded.permissions).toEqual([]);
    expect(loaded.todos).toEqual([]);
    expect(loaded.diagnostics).toEqual({});
    expect(loaded.alerts).toEqual([]);
    expect(loaded.ledgerNotices).toEqual([]);
    expect(loaded.selectedToolCallId).toBeNull();
    expect(loaded.sessions.map((entry) => entry.id)).toEqual([SESSION_ID_2, SESSION_ID]);
    expect(loaded.announcement).toBe('Loaded Older thread.');
  });

  it('handles a brand-new empty session', () => {
    const state = stateFromSessionDetail(baseState(), {
      session: session({ id: SESSION_ID_2, title: '', mode: 'plan', model_id: 'claude-haiku-4-5' }),
      messages: [],
      model_id: 'claude-haiku-4-5',
      mode: 'plan',
      reasoning_effort: null,
      reasoning_variants: [{ id: 'default', label: 'Default' }],
      busy: false,
      running_session_id: null,
    });
    expect(state.turns).toEqual([]);
    expect(state.mode).toBe('plan');
    expect(state.modelId).toBe('claude-haiku-4-5');
    expect(state.activeSessionId).toBe(SESSION_ID_2);
  });
});

describe('mode, selection and notice helpers', () => {
  it('setMode updates the effective mode, active session and rail badge', () => {
    const state = setMode(baseState(), 'plan');
    expect(state.mode).toBe('plan');
    expect(state.activeSession?.mode).toBe('plan');
    expect(state.sessions.find((entry) => entry.id === SESSION_ID)?.mode).toBe('plan');
    expect(state.announcement).toBe('Mode set to plan.');
  });

  it('selectTool stores and clears the selected call id', () => {
    let state = selectTool(baseState(), 'c1');
    expect(state.selectedToolCallId).toBe('c1');
    expect(selectedTool(state)).toBeNull();
    state = selectTool(state, null);
    expect(state.selectedToolCallId).toBeNull();
  });

  it('addNotice attaches to a specific turn when given and to the ledger otherwise', () => {
    let state = beginOptimisticTurn(baseState(), 'Hi', NOW);
    state = addNotice(state, state.turns[0].id, 'info', 'inline');
    state = addNotice(state, null, 'info', 'global');
    expect(state.turns[0].notices.map((notice) => notice.text)).toEqual(['inline']);
    expect(state.ledgerNotices.map((notice) => notice.text)).toEqual(['global']);
  });

  it('allTools returns tools across turns in order', () => {
    let state = beginOptimisticTurn(baseState(), 'One', NOW);
    state = apply(state, started('a', 'read', {}), NOW + 1);
    state = apply(state, finished('completed', 1), NOW + 2);
    state = beginOptimisticTurn(state, 'Two', NOW + 3);
    state = apply(state, started('b', 'bash', {}), NOW + 4);
    expect(state.turns.flatMap((turn) => turn.tools.map((tool: ToolStepView) => tool.name))).toEqual([
      'read',
      'bash',
    ]);
  });
});

describe('reasoning variant state (T6.1)', () => {
  it('carries reasoning_effort + reasoning_variants from the workspace snapshot', () => {
    const variants = [
      { id: 'default' as const, label: 'Default' },
      { id: 'low' as const, label: 'Low' },
      { id: 'medium' as const, label: 'Medium' },
      { id: 'high' as const, label: 'High' },
      { id: 'xhigh' as const, label: 'XHigh' },
      { id: 'max' as const, label: 'Max' },
    ];
    const selected = stateFromSnapshot(
      snapshot({
        model_id: 'muse-ember-1.1',
        reasoning_effort: 'max',
        reasoning_variants: variants,
      }),
    );
    expect(selected.reasoningEffort).toBe('max');
    expect(selected.reasoningVariants).toEqual(variants);
    expect(stateFromSnapshot(snapshot({ reasoning_effort: null })).reasoningEffort).toBeNull();
    // A snapshot without variants (older host) falls back safely to an empty list.
    const legacy = stateFromSnapshot(snapshot());
    expect(legacy.reasoningEffort).toBeNull();
    expect(legacy.reasoningVariants).toHaveLength(6);
  });

  it('keeps the active variant across turns and mode switches (only snapshot updates change it)', () => {
    const selected = stateFromSnapshot(
      snapshot({ reasoning_effort: 'high', reasoning_variants: [{ id: 'default', label: 'Default' }, { id: 'high', label: 'High' }] }),
    );
    const afterMode = stateFromSnapshot(
      snapshot({
        mode: 'plan',
        reasoning_effort: 'high',
        reasoning_variants: [{ id: 'default', label: 'Default' }, { id: 'high', label: 'High' }],
      }),
      selected,
    );
    expect(afterMode.reasoningEffort).toBe('high');
    expect(afterMode.mode).toBe('plan');
  });

  it('cycles reasoning variants in catalog order and wraps back to Default', () => {
    const variants = [
      { id: 'default' as const, label: 'Default' },
      { id: 'low' as const, label: 'Low' },
      { id: 'high' as const, label: 'High' },
    ];
    expect(nextReasoningVariant(variants, null)?.id).toBe('low');
    expect(nextReasoningVariant(variants, 'low')?.id).toBe('high');
    expect(nextReasoningVariant(variants, 'high')?.id).toBe('default');
    // A stale/unknown effort safely restarts at Default.
    expect(nextReasoningVariant(variants, 'xhigh')?.id).toBe('default');
    // Non-reasoning models expose only Default (or nothing): no-op, never a fake cycle.
    expect(nextReasoningVariant([{ id: 'default', label: 'Default' }], null)).toBeNull();
    expect(nextReasoningVariant([], null)).toBeNull();
  });
});


const STEER_ID = '11111111-1111-4111-8111-111111111111';

function steerInjected(text = 'STEER_OK please', messageId = STEER_ID): AgentEvent {
  return { type: 'steer_injected', session_id: SESSION_ID, message_id: messageId, text };
}

/** A running turn that has already started a tool call (the steer window). */
function runningToolTurn(): WorkbenchState {
  let state = beginOptimisticTurn(baseState(), 'Run the check', NOW);
  state = apply(state, started('call_1', 'bash', { command: 'sleep 3' }), NOW + 1);
  return state;
}

describe('mid-turn steer state (T55)', () => {
  it('adds an optimistic Steered card without stealing the streaming target', () => {
    let state = runningToolTurn();
    const originalId = state.turns[0].id;
    state = beginSteerTurn(state, { messageId: STEER_ID, text: 'STEER_OK please' }, NOW + 10);
    expect(state.turns).toHaveLength(2);
    expect(state.turns[1].request).toEqual({
      id: STEER_ID,
      text: 'STEER_OK please',
      createdAt: NOW + 10,
      steered: true,
    });
    expect(state.turns[1].steerPending).toBe(true);
    expect(state.turns[1].status).toBe('streaming');
    expect(state.busy).toBe(true);
    // The in-flight step's remaining events still target the original turn.
    expect(state.streamingTurnId).toBe(originalId);
    // Dedupe by message id (the injected event may already have added it).
    expect(beginSteerTurn(state, { messageId: STEER_ID, text: 'STEER_OK please' }, NOW + 11).turns).toHaveLength(2);
    expect(state.announcement).toBe('Steered the running turn.');
  });

  it('moves the streaming target to the steer card on steer_injected and dedupes by id', () => {
    let state = runningToolTurn();
    // The event races ahead of the steer_prompt response: it creates the card.
    state = apply(state, steerInjected(), NOW + 10);
    expect(state.turns).toHaveLength(2);
    expect(state.turns[1]).toMatchObject({
      id: `turn-${STEER_ID}`,
      request: { id: STEER_ID, text: 'STEER_OK please', steered: true },
    });
    expect(state.turns[1].steerPending).toBeUndefined();
    expect(state.streamingTurnId).toBe(state.turns[1].id);
    // The response then arrives: the optimistic add is a no-op.
    const before = state;
    state = beginSteerTurn(state, { messageId: STEER_ID, text: 'STEER_OK please' }, NOW + 11);
    expect(state).toBe(before);
    // Continuation text attaches to the steered card, not the original turn.
    state = apply(state, textDelta('STEER_OK', MESSAGE_ID_2), NOW + 12);
    expect(state.turns[0].blocks).toHaveLength(0);
    expect(state.turns[1].blocks).toHaveLength(1);
    // A duplicate injected event never creates a second card.
    state = apply(state, steerInjected(), NOW + 13);
    expect(state.turns).toHaveLength(2);
  });

  it('confirms an existing optimistic card and moves streaming when steer_injected arrives after it', () => {
    let state = runningToolTurn();
    state = beginSteerTurn(state, { messageId: STEER_ID, text: 'STEER_OK please' }, NOW + 10);
    const originalId = state.turns[0].id;
    state = apply(state, steerInjected(), NOW + 11);
    expect(state.turns).toHaveLength(2);
    expect(state.turns[1].steerPending).toBe(false);
    expect(state.streamingTurnId).toBe(state.turns[1].id);
    expect(state.streamingTurnId).not.toBe(originalId);
    // The continuation step's step_finished and final answer land on the steered card.
    state = apply(state, textDelta('STEER_OK', MESSAGE_ID_2), NOW + 12);
    state = apply(state, stepFinished(2, USAGE, 0.02, MESSAGE_ID_2), NOW + 13);
    expect(state.turns[1].steps).toBe(2);
  });

  it('settles the running turn and the steered turn on turn_finished', () => {
    let state = runningToolTurn();
    state = apply(state, textDelta('before steer', MESSAGE_ID), NOW + 2);
    state = beginSteerTurn(state, { messageId: STEER_ID, text: 'STEER_OK please' }, NOW + 5);
    state = apply(state, steerInjected(), NOW + 6);
    state = apply(state, textDelta('STEER_OK', MESSAGE_ID_2), NOW + 7);
    state = apply(state, finished('completed', 2), NOW + 10);
    expect(state.busy).toBe(false);
    expect(state.streamingTurnId).toBeNull();
    expect(state.turns.map((turn) => turn.status)).toEqual(['completed', 'completed']);
    expect(state.turns[0].finishedAt).toBe(NOW + 10);
    expect(state.turns[1].finishedAt).toBe(NOW + 10);
    expect(state.turns[1].steps).toBe(2);
    // Normal completion stays quiet; a cancelled end leaves the pending steer
    // flag for the App to move into the follow-up queue (no text loss).
    expect(state.turns[1].notices).toEqual([]);
  });

  it('keeps an un-injected steer flagged as pending on a cancelled turn for re-queueing', () => {
    let state = runningToolTurn();
    state = beginSteerTurn(state, { messageId: STEER_ID, text: 'pending steer' }, NOW + 5);
    state = apply(state, finished('cancelled', 1), NOW + 10);
    expect(state.busy).toBe(false);
    expect(state.streamingTurnId).toBeNull();
    expect(state.turns.map((turn) => turn.status)).toEqual(['cancelled', 'cancelled']);
    expect(state.turns[1].steerPending).toBe(true);
    // No step boundary was reached, so the streaming target was still the
    // original turn: the abnormal-stop notice lands there (once), not on the
    // pending steer card the App is about to re-queue and remove.
    expect(state.turns[0].notices).toHaveLength(1);
    expect(state.turns[0].notices[0]).toMatchObject({ kind: 'warning' });
    expect(state.turns[1].notices).toEqual([]);
  });
});


describe('T71 ephemeral new-thread draft vs a background turn (T64)', () => {
  /** Ephemeral draft displayed while SESSION_ID's turn runs in the background. */
  function detached(): WorkbenchState {
    return {
      ...baseState(),
      activeSessionId: null,
      activeSession: null,
      turns: [],
      busy: true,
      runningSessionId: SESSION_ID,
      runningSessionIds: [SESSION_ID],
      streamingTurnId: null,
      todos: [],
      diagnostics: {},
      permissions: [],
    };
  }

  it('ignores deltas, tools, todos and errors from the background turn', () => {
    const state = detached();
    const afterDelta = apply(state, textDelta('background bleed'), NOW + 1);
    expect(afterDelta.turns).toEqual([]);
    expect(afterDelta.activeSessionId).toBeNull();
    expect(afterDelta.streamingTurnId).toBeNull();
    const afterTool = apply(state, started('call-bg', 'bash', { command: 'ls' }), NOW + 2);
    expect(afterTool.turns).toEqual([]);
    const afterTodo = apply(
      state,
      { type: 'todo_list_updated', session_id: SESSION_ID, todos: [{ id: 't1', content: 'bg', status: 'pending' }] },
      NOW + 3,
    );
    expect(afterTodo.todos).toEqual([]);
    const afterError = apply(
      state,
      { type: 'error', session_id: SESSION_ID, message: 'background failed', fatal: false },
      NOW + 4,
    );
    expect(afterError.ledgerNotices).toEqual([]);
    expect(afterError.alerts).toEqual([]);
  });

  it('settles a background turn_finished without adopting the session or touching the empty draft', () => {
    const state = detached();
    const after = apply(state, finished('completed', 2), NOW + 5);
    expect(after.busy).toBe(false);
    expect(after.runningSessionId).toBeNull();
    expect(after.activeSessionId).toBeNull();
    expect(after.activeSession).toBeNull();
    expect(after.turns).toEqual([]);
    expect(after.permissions).toEqual([]);
    // Once idle, the first send's session_created + deltas are adopted normally.
    let sending = beginOptimisticTurn(after, 'first prompt from the new thread', NOW + 6);
    expect(sending.turns).toHaveLength(1);
    sending = apply(
      sending,
      {
        type: 'session_created',
        session_id: SESSION_ID_2,
        parent_id: null,
        title: '',
        workspace_path: '/work/demo',
        mode: 'build',
        model_id: 'claude-sonnet-4-5',
        created_at: NOW + 6,
      },
      NOW + 7,
    );
    expect(sending.activeSessionId).toBe(SESSION_ID_2);
    expect(sending.turns).toHaveLength(1);
    sending = apply(sending, textDelta('first token', MESSAGE_ID, SESSION_ID_2), NOW + 8);
    expect(sending.turns[0]?.blocks.map((block) => (block.kind === 'text' ? block.text : ''))).toEqual([
      'first token',
    ]);
  });
});

describe('provisional tool input', () => {
  const start = () => beginOptimisticTurn(baseState(), 'read this', NOW);
  const tick = { type: 'tool_input_progress', session_id: SESSION_ID, message_id: MESSAGE_ID,
    pending_calls: 1, argument_bytes: 0 } as const;
  const clear = { ...tick, pending_calls: 0 };
  const retry = { type: 'provider_retry', session_id: SESSION_ID, message_id: MESSAGE_ID,
    attempt: 1, delay_ms: 500, status: null } as const;

  it('updates only the status while waiting for a complete request', () => {
    const active = apply(start(), retry);
    const shown = apply(active, tick);
    expect(shown.retryStatus).toBeNull();
    expect(shown.announcement).toBe('');
    expect(streamingLabel(shown)).toBe('Preparing tool call');
    expect(streamingLabel(apply(shown, { ...tick, argument_bytes: 1023 }))).toBe('Preparing tool call · 1023 B');
    const next = apply(shown, { ...tick, pending_calls: 2, argument_bytes: 3073 });
    expect(streamingLabel(next)).toBe('Preparing 2 tool calls · 3 KiB');
    expect(apply(next, { ...tick, pending_calls: 2, argument_bytes: 3074 })).toBe(next);
    expect(next.turns).toBe(active.turns);
    expect(next.contextHistory).toBe(active.contextHistory);
    expect(next.permissions).toBe(active.permissions);
    const withdrawn = apply(next, clear);
    expect(withdrawn.toolInput).toBeNull();
    expect(streamingLabel(withdrawn)).toBe(streamingLabel(start()));
    expect(apply(withdrawn, clear)).toBe(withdrawn);
    const running = apply(next, started('one', 'read', {}));
    expect(streamingLabel(running)).toBe('Running read…');
    expect(running.turns.at(-1)?.tools).toHaveLength(1);
    expect(running.toolInput).toBeNull();
  });

  it('ignores stray, replayed, malformed and late updates', () => {
    const idle = baseState();
    expect(apply(idle, tick)).toBe(idle);
    const active = start();
    const seen = { ...active, contextHistory: { ...active.contextHistory, restored: new Set([MESSAGE_ID]) } };
    const draft = { ...active, activeSessionId: null };
    expect(apply(seen, tick)).toBe(seen);
    expect(apply(draft, tick)).toBe(draft);
    const shown = apply(active, tick);
    for (const event of [
      { ...tick, session_id: SESSION_ID_2 }, { ...tick, message_id: MESSAGE_ID_2 },
      { ...clear, message_id: MESSAGE_ID_2 }, { ...clear, argument_bytes: 1 },
      { ...tick, message_id: '' }, { ...tick, message_id: '00000000-0000-0000-0000-000000000000' },
      ...[-1, NaN, 1.5, Infinity, 2 ** 53].map((argument_bytes) => ({ ...tick, argument_bytes })),
      ...[-1, NaN, 1.5, Infinity, 2 ** 32].map((pending_calls) => ({ ...tick, pending_calls })),
    ]) expect(apply(shown, event)).toBe(shown);
    const step = apply(shown, stepFinished(1));
    expect(step.toolInput).toBeNull();
    expect(apply(step, tick)).toBe(step);
    const next = apply(step, { ...tick, message_id: MESSAGE_ID_2 });
    expect(next.toolInput?.messageId).toBe(MESSAGE_ID_2);
    expect(apply(next, clear)).toBe(next);
  });

  it('yields to cancellation and clears on resumption, error, finish or resync', () => {
    const shown = apply(start(), tick);
    const stopping = setCancelling(shown, true);
    expect(streamingLabel(stopping)).toBe('Stopping…');
    expect(apply(stopping, { ...tick, argument_bytes: 52 })).toBe(stopping);
    expect(apply(stopping, clear).toolInput).toBeNull();
    for (const event of [textDelta('text'), reasoningDelta('reasoning'), retry,
      { type: 'turn_finished', session_id: SESSION_ID, steps: 0, reason: 'cancelled' },
      { type: 'error', session_id: SESSION_ID, fatal: true, message: 'failure' }] satisfies AgentEvent[]) {
      expect(apply(shown, event).toolInput).toBeNull();
    }
    expect(stateFromSnapshot(snapshot(), shown).toolInput).toBeNull();
  });
});

describe('provider retry progress', () => {
  const retry = { type: 'provider_retry', session_id: SESSION_ID, message_id: MESSAGE_ID,
    attempt: 2, delay_ms: 2300, status: 429 } as const;

  it('does not attach retries to drafts, replacement sessions, workers, malformed ids or retired runs', () => {
    const active = beginOptimisticTurn(baseState(), 'please help', NOW);
    const nil = '00000000-0000-0000-0000-000000000000';
    const draft = beginOptimisticTurn(stateFromSnapshot(snapshot({ session: null })), 'Draft', NOW);
    expect(apply(draft, retry)).toBe(draft);
    expect(draft.activeSessionId).toBeNull();
    for (const board of [
      { ...active, workspacePath: '' },
      { ...active, activeSession: null },
      { ...active, activeSession: session({ parent_id: SESSION_ID_2 }) },
      { ...active, activeSession: session({ id: SESSION_ID_2 }) },
      { ...active, sessions: [session({ created_at: NOW })] },
      { ...active, activeSessionId: nil, activeSession: session({ id: nil }), runningSessionIds: [nil] },
      { ...active, runningSessionIds: [SESSION_ID_2] },
    ]) {
      expect(apply(board, { ...retry, session_id: board.activeSessionId! })).toBe(board);
    }
    for (const invalid of [
      ...[nil, '', MESSAGE_ID.toUpperCase(), 'private'].map(message_id => ({ ...retry, message_id })),
      ...[0, -1, 0.2, 2 ** 32, NaN, Infinity].map(attempt => ({ ...retry, attempt })),
      ...[-1, Number.MAX_SAFE_INTEGER + 1, NaN].map(delay_ms => ({ ...retry, delay_ms })),
      ...[0, 99, 500.5, 600].map(status => ({ ...retry, status })),
    ]) expect(apply(active, invalid)).toBe(active);
  });

  it('rejects committed output, running tools, saved requests and steps including old non-tail receipts', () => {
    const active = beginOptimisticTurn(baseState(), 'request', NOW);
    const running = apply(active, started('call', 'read', {}));
    const completedTool = apply(running, completed('call', 'read', 'private'));
    const first = apply(active, stepFinished(1));
    const second = apply(first, stepFinished(2, USAGE, 0.1, MESSAGE_ID_2));
    const saved = stateFromSnapshot(snapshot({
      busy: true, running_session_id: SESSION_ID, messages: [
        userMessage(MESSAGE_ID, 'Private prompt'),
        assistantMessage(MESSAGE_ID_2, [textPart('Private reply')]),
      ],
    }));
    const restored = { ...active, contextHistory: { ...active.contextHistory, restored: new Set([MESSAGE_ID]) } };
    for (const board of [
      apply(active, textDelta('visible')), apply(active, reasoningDelta('thinking')), running,
      completedTool, first, second, saved, restored,
    ]) expect(apply(board, retry)).toBe(board);
    for (const board of [saved, running]) {
      expect(apply(board, { ...retry, message_id: MESSAGE_ID_2 })).toBe(board);
    }
    expect(streamingLabel(running)).toBe('Running read…');
    expect(apply(first, { ...retry, message_id: MESSAGE_ID_2 }).retryStatus).toContain('Retry 2');
  });

  it('binds retry and tool-input transitions to the same live step without rolling back the attempt', () => {
    const active = beginOptimisticTurn(baseState(), 'run', NOW);
    const tick = { type: 'tool_input_progress', session_id: SESSION_ID, message_id: MESSAGE_ID,
      pending_calls: 1, argument_bytes: 27 } as const;
    const shown = apply(active, retry);
    expect(apply(shown, { ...retry, attempt: 1 })).toBe(shown);
    expect(apply(shown, { ...retry, message_id: MESSAGE_ID_2 })).toBe(shown);
    expect(apply(shown, { ...tick, message_id: MESSAGE_ID_2 })).toBe(shown);
    const next = apply(shown, { ...retry, attempt: 3, status: 503 });
    expect(next.retryStatus).toContain('Retry 3');
    const preparing = apply(next, tick);
    expect(preparing.retryOwner).toBeUndefined();
    expect(apply(preparing, { ...retry, message_id: MESSAGE_ID_2 })).toBe(preparing);
    expect(streamingLabel(preparing)).toBe('Preparing tool call · 27 B');
    const resumed = apply(preparing, { ...retry, attempt: 4 });
    expect(resumed.retryStatus).toContain('Retry 4');
    expect(resumed.toolInput).toBeNull();
    const settled = apply(resumed, stepFinished(1));
    expect(settled.retryOwner).toBeUndefined();
    const further = apply(settled, { ...retry, message_id: MESSAGE_ID_2, attempt: 1 });
    expect(further.retryStatus).toContain('Retry 1');
    expect(apply(further, stepFinished(1))).toBe(further);
    expect(apply(further, retry)).toBe(further);
    const background = { ...further, runningSessionIds: [SESSION_ID, SESSION_ID_2] };
    const othersFinished = apply(background, {
      type: 'turn_finished', session_id: SESSION_ID_2, steps: 1, reason: 'completed',
    });
    expect(othersFinished.retryOwner).toBe(further.retryOwner);
    expect(othersFinished.retryStatus).toBe(further.retryStatus);
    expect(apply(othersFinished, finished('completed')).retryOwner).toBeUndefined();
  });

  it('shows a scoped wait with no fabricated transcript entry and clears it on response', () => {
    const idle = baseState();
    expect(apply(idle, retry)).toBe(idle);
    const active = beginOptimisticTurn(idle, 'please help', NOW);
    const shown = apply(active, retry);
    expect(streamingLabel(shown)).toBe('Retry 2 after 2.3 s · HTTP 429');
    expect(shown.announcement).toBe(streamingLabel(shown));
    expect(shown.turns).toBe(active.turns);
    expect(apply(shown, { ...retry, session_id: SESSION_ID_2 })).toBe(shown);
    expect(apply(shown, { ...retry, status: 900 })).toBe(shown);
    expect(apply(shown, { ...retry, delay_ms: NaN })).toBe(shown);
    const resumed = apply(shown, textDelta('OK'));
    expect(streamingLabel(resumed)).toBe('Responding…');
    expect(resumed.retryStatus).toBeNull();
    expect(resumed.announcement).not.toContain('Retry');
  });

  it('keeps cancellation foremost and clears progress on finish, error or resync', () => {
    const started = beginOptimisticTurn(baseState(), 'test', NOW);
    const shown = apply(started, { ...retry, status: null, delay_ms: 500 });
    expect(streamingLabel(shown)).toBe('Retry 2 after 500 ms · network');
    const stopping = setCancelling(shown, true);
    expect(streamingLabel(apply(stopping, retry))).toBe('Stopping…');
    const ended = apply(stopping, { type: 'turn_finished', session_id: SESSION_ID, steps: 0, reason: 'cancelled' });
    expect(ended.retryStatus).toBeNull();
    expect(apply(ended, retry)).toBe(ended);
    expect(apply(shown, { type: 'error', session_id: SESSION_ID, fatal: true, message: 'failure' }).retryStatus).toBeNull();
    expect(stateFromSnapshot(snapshot(), shown).retryStatus).toBeNull();
  });
});

describe('streaming response identity on hydration', () => {
  const answer = 'same **reply**';
  const active = () => apply(beginOptimisticTurn(baseState(), 'check', NOW), textDelta(answer, MESSAGE_ID_2));
  const saved = () => snapshot({
    session: session(),
    messages: [userMessage(MESSAGE_ID, 'check'), assistantMessage(MESSAGE_ID_2, [textPart(answer)])],
  });

  it.each(['completed', 'max_steps', 'cancelled', 'error'] as const)(
    'keeps the live card while adopting the canonical ids after %s',
    (status) => {
      const prior = apply(active(), finished(status));
      const hydrated = stateFromSnapshot(saved(), prior);
      const canonical = 'turn-' + MESSAGE_ID;
      expect(hydrated.turns[0]).toMatchObject({
        id: canonical, renderKey: prior.turns[0].id, request: { id: MESSAGE_ID }, status,
      });
      expect(stateFromSnapshot(saved(), hydrated).turns[0]).toMatchObject({
        id: canonical, renderKey: prior.turns[0].id,
      });
      expect(stateFromSnapshot(saved(), prior, { fresh: true }).turns[0].renderKey).toBeUndefined();
      expect(stateFromSnapshot(saved(), hydrated, { fresh: true }).turns[0].renderKey).toBeUndefined();
    },
  );

  it('does not repurpose a selected card for a different chat, workspace or assistant message', () => {
    const prior = active();
    const other = saved();
    other.session = session({ id: SESSION_ID_2 });
    other.messages = other.messages.map((row) => ({ ...row, session_id: SESSION_ID_2 }));
    const mixed = saved();
    mixed.messages[1] = assistantMessage(MESSAGE_ID_2, [textPart(answer)], NOW, SESSION_ID_2);
    const foreign = saved();
    foreign.messages[1] = assistantMessage('different-answer', [textPart(answer)]);
    const edited = saved();
    edited.messages[1] = assistantMessage(MESSAGE_ID_2, [textPart(answer + '!')]);
    const extra = saved();
    extra.messages.push(assistantMessage('another-part', [textPart(answer)]));
    for (const next of [other, { ...saved(), workspace_path: '/elsewhere' }, mixed, foreign, edited, extra]) {
      expect(stateFromSnapshot(next, prior).turns[0].renderKey).toBeUndefined();
      expect(stateFromSnapshot(next, stateFromSnapshot(saved(), prior)).turns[0].renderKey).toBeUndefined();
    }
    // The in-flight placeholder shortcut must also be scoped to this owner.
    const placeholder = { ...other, busy: true, running_session_id: SESSION_ID_2, messages: [other.messages[0]] };
    expect(stateFromSnapshot(placeholder, prior).turns[0].blocks).toEqual([]);
    const replacement = saved();
    replacement.messages[0] = userMessage('new-prompt', 'check');
    expect(stateFromSnapshot(replacement, stateFromSnapshot(saved(), prior)).turns[0].renderKey).toBeUndefined();
  });

  it('distinguishes repeated identical answers in one chat', () => {
    const existing = stateFromSnapshot(saved());
    const next = beginOptimisticTurn(existing, 'check', NOW);
    const prior = apply(next, textDelta(answer, 'second-answer'));
    const both = saved();
    both.messages.push(userMessage('second-prompt', 'check'), assistantMessage('second-answer', [textPart(answer)]));
    const { turns } = stateFromSnapshot(both, prior);
    expect(turns).toHaveLength(2);
    expect(turns[0].renderKey).toBeUndefined();
    expect(turns[1].renderKey).toBe(prior.turns[1].id);
    expect(turns[1].id).toBe('turn-second-prompt');
  });
});

describe('picker ownership while hydrating the workbench', () => {
  const picker = { owner: '1'.repeat(64), catalog: 'a'.repeat(64) };
  const next = { ...picker, owner: '2'.repeat(64) };
  const active = stateFromSnapshot(snapshot({ picker }));
  const detail = { ...snapshot(), session: session({ id: SESSION_ID_2 }), picker: next };

  it('accepts new chat owners only with the matching inventory and never downgrades a guarded host', () => {
    expect(stateFromSessionDetail(active, detail).picker).toEqual(next);
    const mismatch = { ...next, catalog: 'b'.repeat(64) };
    for (const receipt of [undefined, null, mismatch, { ...next, catalog: 'g'.repeat(64) }, { ...next, raw: 'unknown' }]) {
      expect(stateFromSessionDetail(active, { ...detail, picker: receipt }).picker).toBeNull();
    }
    expect(stateFromSnapshot(snapshot(), active).picker).toBeNull();
    expect(stateFromSnapshot(snapshot({ picker: mismatch }), active).picker).toEqual(mismatch);
    expect(stateFromSessionDetail(baseState(), { ...detail, picker: undefined }).picker).toBeUndefined();
    expect(stateFromSessionDetail(baseState(), detail).picker).toBeNull();
  });

  it('expires a pending draft receipt on admission and a mode receipt on enable editing', () => {
    const draft = stateFromSnapshot(snapshot({ session: null, sessions: [], picker }));
    expect(adoptSentSession(draft, SESSION_ID).picker).toBeNull();
    expect(setMode(active, 'plan').picker).toBeNull();
    expect(setMode(active, 'build').picker).toEqual(picker);
    expect(setMode(baseState(), 'plan').picker).toBeUndefined();
  });
});

describe('live tool ownership', () => {
  const active = () => beginOptimisticTurn(baseState(), 'Inspect', NOW);
  const progress: AgentEvent = {
    type: 'tool_call_progress', session_id: SESSION_ID, call_id: 'same', delta: 'shared progress',
  };

  it('does not rename running and hidden calls or accept a completion from another owner', () => {
    for (const name of ['read', 'todowrite']) {
      const board = apply(active(), started('same', name, { path: 'private.rs' }));
      for (const event of [
        started('same', 'write', { path: 'wrong.rs' }),
        completed('same', 'write', 'wrong', { diff: DIFF }),
        completed('same', '', 'no tool name'), completed('same', name, 'stale', { messageId: MESSAGE_ID_2 }),
      ]) expect(apply(board, event)).toBe(board);
      const exact = apply(board, completed('same', name, 'right'));
      expect(exact.turns[0].tools).toHaveLength(1);
      expect(exact.turns[0].tools[0]).toMatchObject({
        name, status: 'completed', output: name === 'read' ? 'right' : '',
        arguments: name === 'read' ? { path: 'private.rs' } : null,
      });
    }
  });

  it('leaves terminal ownership intact through late starts, replayed results and a new turn', () => {
    const first = apply(active(), started('same', 'read', { path: 'one' }));
    const finishedTool = apply(first, completed('same', 'read', 'first'));
    const later = beginOptimisticTurn(apply(finishedTool, finished('completed')), 'More', NOW + 2);
    for (const board of [finishedTool, later]) {
      expect(apply(board, started('same', 'read', { path: 'other' }))).toBe(board);
      expect(apply(board, completed('same', 'read', 'overwritten', { isError: true }))).toBe(board);
      expect(apply(board, progress)).toBe(board);
    }
    const next = apply(later, started('same', 'read', { path: 'two' }, MESSAGE_ID_2));
    expect(apply(next, completed('same', 'read', 'late'))).toBe(next);
    const final = apply(next, completed('same', 'read', 'second', { messageId: MESSAGE_ID_2 }));
    expect(final.turns.flatMap(turn => turn.tools.map(tool => [tool.arguments, tool.output]))).toEqual([
      [{ path: 'one' }, 'first'], [{ path: 'two' }, 'second'],
    ]);
  });

  it('drops unowned progress between parallel owners and accepts their exact reversed receipts', () => {
    const one = apply(active(), started('same', 'read', { path: 'one' }));
    const both = apply(one, started('same', 'read', { path: 'two' }, MESSAGE_ID_2));
    expect(apply(both, progress)).toBe(both);
    const second = apply(both, completed('same', 'read', 'second', { messageId: MESSAGE_ID_2 }));
    expect(apply(second, progress)).toBe(second);
    const final = apply(second, completed('same', 'read', 'first'));
    expect(final.turns[0].tools.map(tool => [tool.messageId, tool.output, tool.progress])).toEqual([
      [MESSAGE_ID, 'first', ''], [MESSAGE_ID_2, 'second', ''],
    ]);
  });

  it('withholds both outcomes after competing receipts for a revised start and keeps ordinary duplicates stable', () => {
    const original = apply(active(), started('same', 'read', { path: 'one' }));
    const repeated = apply(original, started('same', 'read', { path: 'one' }));
    const single = apply(repeated, completed('same', 'read', 'first'));
    expect(apply(single, completed('same', 'read', 'second'))).toBe(single);
    const revised = apply(apply(original, progress), started('same', 'read', { path: 'two' }));
    expect(revised.turns[0].tools[0].progress).toBe('');
    const result = apply(revised, completed('same', 'read', 'first', { diff: DIFF }));
    const conflict = apply(result, completed('same', 'read', 'second', { isError: true }));
    expect(conflict.turns[0].tools).toHaveLength(1);
    expect(conflict.turns[0].tools[0]).toMatchObject({
      status: 'unknown', conflictingResults: true, arguments: null, output: '', diff: null, images: [],
    });
    expect(apply(conflict, completed('same', 'read', 'third'))).toBe(conflict);
    expect(apply(conflict, started('same', 'read', { path: 'three' }))).toBe(conflict);
  });

  it('retires a conflicting live diff without retargeting its output or a pending file action', () => {
    const running = apply(active(), started('same', 'edit', { path: 'one' }));
    const first = apply(running, completed('same', 'edit', 'original', { diff: DIFF }));
    const other = completed('same', 'edit', 'changed', { diff: DIFF.replaceAll('lib.rs', 'other.rs') });
    const blocked = apply(first, other);
    expect(first.turns[0].tools[0].diff).toBe(DIFF);
    expect(blocked.turns[0].tools[0]).toEqual({ ...first.turns[0].tools[0], diff: null, changeChecked: true });
    expect(apply(blocked, other)).toBe(blocked);
    expect(apply(blocked, completed('same', 'edit', 'changed again', { diff: DIFF }))).toBe(blocked);
  });

  it('only fills a missing legacy diff on a byte-identical success without replacing the saved receipt', () => {
    const messages = [
      userMessage('prompt', 'Edit'), assistantMessage(MESSAGE_ID, [toolCallPart('same', 'write', { path: 'one' })]),
      toolMessage(MESSAGE_ID_2, [toolResultPart('same', 'write', 'done')]),
    ];
    const board = stateFromSnapshot(snapshot({ messages, busy: true, running_session_ids: [SESSION_ID] }));
    for (const event of [
      completed('same', 'write', 'changed', { diff: DIFF }),
      completed('same', 'write', 'done', { diff: DIFF, isError: true }),
      completed('same', 'write', 'done', { diff: DIFF, truncated: true }),
    ]) expect(apply(board, event)).toBe(board);
    const done = apply(board, completed('same', 'write', 'done', { diff: DIFF }));
    expect(done.turns[0].tools[0]).toEqual({ ...board.turns[0].tools[0], diff: DIFF });
    expect(apply(done, completed('same', 'write', 'done', { diff: 'replacement' }))).toBe(done);
  });
});
