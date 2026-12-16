import { describe, expect, it } from 'vitest';
import type { AgentEvent, MessageDto, PermissionRequest } from '../contract';
import {
  backgroundTurnNotice,
  isTransientSwitchError,
  isViewingOtherWhileRunning,
  isViewingRunningSession,
  mergeLiveTurns,
  overlayLiveSessionExtras,
  runningElsewhereNotice,
  runningSessionIdFor,
  runningSessionLabel,
  sessionWorkspaceDiffersFrom,
} from '../lib/backgroundSessions';
import {
  adoptSentSession,
  applyAgentEvent,
  beginOptimisticTurn,
  beginSteerTurn,
  stateFromSessionDetail,
  stateFromSnapshot,
  type WorkbenchState,
} from '../lib/workbench';
import {
  CHILD_SESSION_ID,
  NOW,
  SESSION_ID,
  SESSION_ID_2,
  assistantMessage,
  session,
  snapshot,
  textPart,
  toolCallPart,
  toolMessage,
  toolResultPart,
  userMessage,
} from './fixtures';

const RUNNING = SESSION_ID;
const VIEWED = SESSION_ID_2;
const MSG_1 = 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa';
const MSG_2 = 'bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb';
const STEERED_MSG = 'dddddddd-dddd-4ddd-8ddd-dddddddddddd';

function pairState(overrides: Partial<WorkbenchState> = {}): WorkbenchState {
  const base = stateFromSnapshot(
    snapshot({
      busy: true,
      running_session_id: RUNNING,
      session: session({ id: VIEWED, title: 'Viewed thread' }),
      sessions: [
        session({ id: RUNNING, title: 'Running thread' }),
        session({ id: VIEWED, title: 'Viewed thread' }),
      ],
      messages: [],
    }),
    undefined,
    { fresh: true },
  );
  return {
    ...base,
    // The viewed transcript has one settled turn; the running session's live
    // turn is in the hidden cache, never in this board.
    turns: [
      {
        id: 'turn-viewed',
        request: { id: 'v-user', text: 'Viewed question', createdAt: NOW - 1000 },
        blocks: [],
        tools: [],
        notices: [],
        usage: {
          inputTokens: 0,
          outputTokens: 0,
          cacheReadTokens: 0,
          cacheWriteTokens: 0,
          costUsd: 0,
        },
        steps: 0,
        status: 'completed',
        startedAt: NOW - 1000,
        finishedAt: NOW - 900,
        sequence: 0,
      },
    ],
    ...overrides,
  };
}

function permission(overrides: Partial<PermissionRequest> = {}): PermissionRequest {
  return {
    id: 'eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee',
    session_id: RUNNING,
    action: 'shell',
    target: 'sleep 2',
    description: 'test',
    ...overrides,
  };
}

describe('running-session helpers (T56)', () => {
  it('resolves the running session only while busy', () => {
    const idle = { busy: false, runningSessionId: null, activeSessionId: VIEWED };
    expect(runningSessionIdFor(idle)).toBeNull();
    expect(isViewingRunningSession(idle)).toBe(false);
    expect(isViewingOtherWhileRunning(idle)).toBe(false);

    const viewedRunning = {
      busy: true,
      runningSessionId: RUNNING,
      activeSessionId: RUNNING,
    };
    expect(runningSessionIdFor(viewedRunning)).toBe(RUNNING);
    expect(isViewingRunningSession(viewedRunning)).toBe(true);
    expect(isViewingOtherWhileRunning(viewedRunning)).toBe(false);

    const viewingOther = {
      busy: true,
      runningSessionId: RUNNING,
      activeSessionId: VIEWED,
    };
    expect(runningSessionIdFor(viewingOther)).toBe(RUNNING);
    expect(isViewingRunningSession(viewingOther)).toBe(false);
    expect(isViewingOtherWhileRunning(viewingOther)).toBe(true);

    // Legacy/partial state with only `busy`: the displayed session is running.
    expect(
      runningSessionIdFor({ busy: true, runningSessionId: null, activeSessionId: RUNNING }),
    ).toBe(RUNNING);
    expect(
      isViewingOtherWhileRunning({ busy: true, runningSessionId: null, activeSessionId: RUNNING }),
    ).toBe(false);
  });

  it('renders the running-elsewhere notice with a safe title fallback', () => {
    expect(runningElsewhereNotice('Fix the tests')).toBe(
      'A turn is running in “Fix the tests”.',
    );
    expect(runningElsewhereNotice('  ')).toBe('A turn is running in “Untitled”.');
    expect(runningElsewhereNotice(null)).toBe('A turn is running in “Untitled”.');
    expect(runningSessionLabel('  Refactor  ')).toBe('Refactor');
    expect(runningSessionLabel(undefined)).toBe('Untitled');
  });

  it('maps background turn outcomes to honest toasts and unread rules', () => {
    expect(backgroundTurnNotice('completed', 'Fix the tests')).toEqual({
      kind: 'success',
      text: 'Turn finished in “Fix the tests”.',
      unread: true,
    });
    expect(backgroundTurnNotice('max_steps', 'Long task')).toEqual({
      kind: 'warning',
      text: 'Turn stopped at the step limit in “Long task”.',
      unread: true,
    });
    expect(backgroundTurnNotice('error', 'Broken task')).toEqual({
      kind: 'error',
      text: 'Turn failed in “Broken task”.',
      unread: true,
    });
    // An explicit cancel never marks the session unread and says "stopped".
    expect(backgroundTurnNotice('cancelled', 'Cancelled task')).toEqual({
      kind: 'info',
      text: 'Turn stopped in “Cancelled task”.',
      unread: false,
    });
    expect(backgroundTurnNotice('completed', '').text).toBe(
      'Turn finished in “Untitled”.',
    );
  });

  it('recognises only transient switch errors after T64 (and not real failures)', () => {
    // T64 allows viewing another session/workspace/model while a turn runs, so
    // the T56 "finish the running turn first" refusals no longer exist.
    expect(
      isTransientSwitchError(
        'another workspace operation is in progress; try again in a moment',
      ),
    ).toBe(true);
    expect(isTransientSwitchError('the workspace is being updated; try again in a moment')).toBe(
      true,
    );
    expect(
      isTransientSwitchError('Finish the running turn before switching workspaces.'),
    ).toBe(false);
    expect(isTransientSwitchError('session `x` was not found')).toBe(false);
    expect(isTransientSwitchError('the TruongCode runtime has been shut down')).toBe(false);
  });
});

describe('state hydration (T56 running identity)', () => {
  it('keeps the viewed transcript idle when busy belongs to another session', () => {
    const board = stateFromSnapshot(
      snapshot({
        busy: true,
        running_session_id: RUNNING,
        session: session({ id: VIEWED }),
        sessions: [session({ id: RUNNING }), session({ id: VIEWED })],
        messages: [userMessage('v1', 'Viewed question', NOW, VIEWED)],
      }),
    );
    expect(board.busy).toBe(true);
    expect(board.runningSessionId).toBe(RUNNING);
    expect(board.activeSessionId).toBe(VIEWED);
    expect(board.streamingTurnId).toBeNull();
    expect(board.turns[0].status).toBe('completed');
  });

  it('marks the running session transcript streaming when it is displayed', () => {
    const board = stateFromSnapshot(
      snapshot({
        busy: true,
        running_session_id: RUNNING,
        session: session({ id: RUNNING }),
        sessions: [session({ id: RUNNING })],
        messages: [userMessage('u1', 'Slow turn', NOW, RUNNING)],
      }),
    );
    expect(board.runningSessionId).toBe(RUNNING);
    expect(board.streamingTurnId).toBe('turn-u1');
    expect(board.turns[0].status).toBe('streaming');
  });

  it('hydrates SessionDetail busy/running fields without streaming another session', () => {
    const detailFor = (busy: boolean, running: string | null, id = VIEWED) => ({
      session: session({ id }),
      messages: [userMessage('m1', 'Hello', NOW, id)],
      model_id: 'claude-sonnet-4-5',
      mode: 'build' as const,
      reasoning_effort: null,
      reasoning_variants: [{ id: 'default' as const, label: 'Default' }],
      busy,
      running_session_id: running,
    });

    const idle = stateFromSessionDetail(pairState(), detailFor(false, null));
    expect(idle.busy).toBe(false);
    expect(idle.runningSessionId).toBeNull();
    expect(idle.streamingTurnId).toBeNull();

    const viewingOther = stateFromSessionDetail(
      pairState(),
      detailFor(true, RUNNING, VIEWED),
    );
    expect(viewingOther.busy).toBe(true);
    expect(viewingOther.runningSessionId).toBe(RUNNING);
    expect(viewingOther.activeSessionId).toBe(VIEWED);
    expect(viewingOther.streamingTurnId).toBeNull();
    expect(viewingOther.turns[0].status).toBe('completed');

    const returning = stateFromSessionDetail(
      pairState(),
      detailFor(true, RUNNING, RUNNING),
    );
    expect(returning.busy).toBe(true);
    expect(returning.runningSessionId).toBe(RUNNING);
    expect(returning.activeSessionId).toBe(RUNNING);
    expect(returning.streamingTurnId).toBe('turn-m1');
    expect(returning.turns[0].status).toBe('streaming');
  });

  it('adoptSentSession records the running identity only while the turn is live', () => {
    const idle = stateFromSnapshot(snapshot({ busy: false, session: session() }));
    const adopted = adoptSentSession(idle, RUNNING, NOW);
    expect(adopted.activeSessionId).toBe(RUNNING);
    expect(adopted.runningSessionId).toBeNull();

    const optimistic = beginOptimisticTurn(
      stateFromSnapshot(
        snapshot({ busy: false, running_session_id: null, session: session({ id: VIEWED }) }),
      ),
      'next prompt',
      NOW,
    );
    const busyAdopted = adoptSentSession(optimistic, VIEWED, NOW);
    expect(busyAdopted.runningSessionId).toBe(VIEWED);

    // A turn that already finished before the IPC reply must not be revived.
    const settled = applyAgentEvent(busyAdopted, {
      type: 'turn_finished',
      session_id: VIEWED,
      steps: 1,
      reason: 'completed',
    });
    const late = adoptSentSession(settled, VIEWED, NOW);
    expect(late.busy).toBe(false);
    expect(late.runningSessionId).toBeNull();
  });
});

describe('hidden session event routing (T56)', () => {
  it('ignores transcript events from the background running session', () => {
    const state = pairState();
    const events: AgentEvent[] = [
      { type: 'text_delta', session_id: RUNNING, message_id: MSG_1, delta: 'hidden text' },
      {
        type: 'reasoning_delta',
        session_id: RUNNING,
        message_id: MSG_1,
        delta: 'hidden thought',
      },
      {
        type: 'tool_call_started',
        session_id: RUNNING,
        message_id: MSG_1,
        call_id: 'call-1',
        name: 'bash',
        arguments: { command: 'sleep 2' },
      },
      {
        type: 'tool_call_completed',
        session_id: RUNNING,
        message_id: MSG_1,
        call_id: 'call-1',
        name: 'bash',
        output: 'done',
        is_error: false,
        truncated: false,
        diff: '--- a\n+++ b\n',
      },
      {
        type: 'step_finished',
        session_id: RUNNING,
        message_id: MSG_1,
        step: 1,
        model_id: 'claude-sonnet-4-5',
        usage: {
          input_tokens: 1,
          output_tokens: 2,
          cache_read_tokens: 0,
          cache_write_tokens: 0,
        },
        cost_usd: 0.01,
      },
      { type: 'error', session_id: RUNNING, message: 'hidden warning', fatal: false },
      { type: 'todo_list_updated', session_id: RUNNING, todos: [] },
    ];
    let next = state;
    for (const event of events) next = applyAgentEvent(next, event, NOW);
    expect(next.turns).toEqual(state.turns);
    expect(next.turns[0].status).toBe('completed');
    expect(next.busy).toBe(true);
    expect(next.runningSessionId).toBe(RUNNING);
    expect(next.activeSessionId).toBe(VIEWED);
    expect(next.alerts).toEqual([]);
    expect(next.ledgerNotices).toEqual([]);
  });

  it('keeps background permissions answerable without writing into the viewed transcript', () => {
    const state = pairState();
    const request = permission();
    const requested = applyAgentEvent(
      state,
      { type: 'permission_requested', request },
      NOW,
    );
    expect(requested.permissions).toEqual([request]);
    expect(requested.turns).toEqual(state.turns);

    const resolved = applyAgentEvent(
      requested,
      { type: 'permission_resolved', request_id: request.id, decision: 'allow' },
      NOW,
    );
    expect(resolved.permissions).toEqual([]);
    // No "Allowed — bash · sleep 2" notice leaks into the viewed session.
    expect(resolved.turns).toEqual(state.turns);
    expect(resolved.ledgerNotices).toEqual([]);
  });

  it('keeps a background subagent permission answerable without a notice leak', () => {
    const state = pairState();
    const request = permission({ session_id: CHILD_SESSION_ID });
    const requested = applyAgentEvent(state, { type: 'permission_requested', request }, NOW);
    expect(requested.permissions).toEqual([request]);
    const resolved = applyAgentEvent(
      requested,
      { type: 'permission_resolved', request_id: request.id, decision: 'allow' },
      NOW,
    );
    expect(resolved.permissions).toEqual([]);
    expect(resolved.turns).toEqual(state.turns);
    expect(resolved.ledgerNotices).toEqual([]);
  });

  it('still attaches the permission notice when the running session is displayed', () => {
    let state = stateFromSnapshot(
      snapshot({
        busy: true,
        running_session_id: RUNNING,
        session: session({ id: RUNNING }),
        sessions: [session({ id: RUNNING })],
        messages: [userMessage('u1', 'Run it', NOW, RUNNING)],
      }),
    );
    const request = permission();
    state = applyAgentEvent(state, { type: 'permission_requested', request }, NOW);
    state = applyAgentEvent(
      state,
      { type: 'permission_resolved', request_id: request.id, decision: 'allow' },
      NOW,
    );
    const notices = state.turns.flatMap((turn) => turn.notices.map((notice) => notice.text));
    expect(notices.some((text) => text.includes('Shell') && text.includes('sleep 2'))).toBe(true);
  });

  it('attaches a subagent permission notice to the displayed parent session', () => {
    let state = stateFromSnapshot(
      snapshot({
        busy: true,
        running_session_id: RUNNING,
        session: session({ id: RUNNING }),
        sessions: [
          session({ id: RUNNING }),
          session({ id: CHILD_SESSION_ID, parent_id: RUNNING, title: 'Explore child' }),
        ],
        messages: [userMessage('u1', 'Explore it', NOW, RUNNING)],
      }),
    );
    const request = permission({ session_id: CHILD_SESSION_ID });
    state = applyAgentEvent(state, { type: 'permission_requested', request }, NOW);
    state = applyAgentEvent(
      state,
      { type: 'permission_resolved', request_id: request.id, decision: 'allow' },
      NOW,
    );
    const notices = state.turns.flatMap((turn) => turn.notices.map((notice) => notice.text));
    expect(notices.some((text) => text.includes('Shell') && text.includes('sleep 2'))).toBe(true);
  });

  it('settles the running state on a hidden turn_finished without touching the transcript', () => {
    let state = pairState({
      permissions: [permission()],
      cancelling: true,
    });
    state = applyAgentEvent(state, {
      type: 'turn_finished',
      session_id: RUNNING,
      steps: 3,
      reason: 'completed',
    });
    expect(state.busy).toBe(false);
    expect(state.cancelling).toBe(false);
    expect(state.runningSessionId).toBeNull();
    expect(state.permissions).toEqual([]);
    expect(state.activeSessionId).toBe(VIEWED);
    expect(state.turns).toHaveLength(1);
    expect(state.turns[0].id).toBe('turn-viewed');
    expect(state.turns[0].notices).toEqual([]);
    expect(state.alerts).toEqual([]);
    expect(state.ledgerNotices).toEqual([]);
  });

  it('does not settle on a child/subagent turn_finished from another session', () => {
    const state = pairState();
    const childFinish = applyAgentEvent(state, {
      type: 'turn_finished',
      session_id: '99999999-9999-4999-8999-999999999999',
      steps: 1,
      reason: 'completed',
    });
    expect(childFinish.busy).toBe(true);
    expect(childFinish.runningSessionId).toBe(RUNNING);
  });

  it('applies turn_finished normally when the running session is displayed', () => {
    let state = stateFromSnapshot(
      snapshot({
        busy: true,
        running_session_id: RUNNING,
        session: session({ id: RUNNING }),
        sessions: [session({ id: RUNNING })],
        messages: [userMessage('u1', 'Run it', NOW, RUNNING)],
      }),
    );
    state = applyAgentEvent(state, {
      type: 'turn_finished',
      session_id: RUNNING,
      steps: 2,
      reason: 'cancelled',
    });
    expect(state.busy).toBe(false);
    expect(state.runningSessionId).toBeNull();
    expect(state.turns[0].status).toBe('cancelled');
    expect(state.turns[0].notices.map((notice) => notice.text)).toContain(
      'Stopped — partial transcript kept.',
    );
  });
});

// ---------------------------------------------------------------------------
// Returning to the running session: reconcile live view with persisted rows
// ---------------------------------------------------------------------------

function persistedTwoStepMessages(): MessageDto[] {
  return [
    userMessage('u1', 'Run a long command', NOW, RUNNING),
    assistantMessage(
      MSG_1,
      [textPart('First I will check.'), toolCallPart('call-1', 'bash', { command: 'sleep 2' })],
      NOW + 10,
      RUNNING,
    ),
    toolMessage(
      't1',
      [toolResultPart('call-1', 'bash', 'slept')],
      NOW + 20,
      RUNNING,
    ),
  ];
}

/** Live view of the running turn as the hidden cache holds it mid-turn. */
function liveMidTurnState(): WorkbenchState {
  let state = stateFromSnapshot(
    snapshot({
      busy: true,
      running_session_id: RUNNING,
      session: session({ id: RUNNING }),
      sessions: [session({ id: RUNNING })],
      messages: persistedTwoStepMessages(),
    }),
  );
  // Simulate the in-flight second step: assistant prose + an in-flight tool.
  state = applyAgentEvent(
    state,
    { type: 'text_delta', session_id: RUNNING, message_id: MSG_2, delta: 'Working on ' },
    NOW + 30,
  );
  state = applyAgentEvent(
    state,
    { type: 'text_delta', session_id: RUNNING, message_id: MSG_2, delta: 'step two…' },
    NOW + 31,
  );
  state = applyAgentEvent(
    state,
    {
      type: 'tool_call_started',
      session_id: RUNNING,
      message_id: MSG_2,
      call_id: 'call-2',
      name: 'bash',
      arguments: { command: 'sleep 3' },
    },
    NOW + 32,
  );
  return state;
}

describe('mergeLiveTurns (T56 return-to-running reconciliation)', () => {
  it('returns persisted turns unchanged when no hidden cache exists', () => {
    const persisted = [userMessage('u1', 'Hello', NOW, RUNNING)];
    const merged = mergeLiveTurns(
      persisted,
      stateFromSnapshot(snapshot({ session: session({ id: RUNNING }), messages: persisted })).turns,
      null,
    );
    expect(merged.turns).toHaveLength(1);
    expect(merged.turns[0].request?.id).toBe('u1');
    expect(merged.streamingTurnId).toBeNull();
  });

  it('keeps persisted messages authoritative and appends only the in-flight assistant content', () => {
    const persisted = persistedTwoStepMessages();
    const persistedTurns = stateFromSnapshot(
      snapshot({ session: session({ id: RUNNING }), messages: persisted }),
    ).turns;
    const live = liveMidTurnState();
    const merged = mergeLiveTurns(persisted, persistedTurns, live);
    expect(merged.turns).toHaveLength(1);
    const turn = merged.turns[0];
    expect(turn.id).toBe('turn-u1');
    expect(turn.request?.id).toBe('u1');
    expect(turn.status).toBe('streaming');
    // Persisted step-1 text appears once; in-flight step-2 text appears once.
    const texts = turn.blocks
      .filter((block) => block.kind === 'text')
      .map((block) => (block.kind === 'text' ? block.text : ''));
    expect(texts).toEqual(['First I will check.', 'Working on step two…']);
    // No duplicated message ids.
    const ids = turn.blocks.flatMap((block) => (block.kind === 'compaction' ? [] : [block.messageId]));
    expect(new Set(ids).size).toBe(ids.length);
    // Persisted tool (call-1) + in-flight tool (call-2), each once.
    expect(turn.tools.map((tool) => tool.callId)).toEqual(['call-1', 'call-2']);
    expect(turn.tools.find((tool) => tool.callId === 'call-2')?.status).toBe('running');
    expect(merged.streamingTurnId).toBe('turn-u1');
  });

  it('matches an optimistic request without a persisted id by text and carries the persisted id', () => {
    // Hidden cache captured right after `send_prompt`: the live turn still has
    // the optimistic request (id null) plus streamed text for MSG_2.
    let live = stateFromSnapshot(
      snapshot({
        busy: true,
        running_session_id: RUNNING,
        session: session({ id: RUNNING }),
        sessions: [session({ id: RUNNING })],
        messages: [],
      }),
    );
    live = beginOptimisticTurn(live, 'Run a long command', NOW, []);
    live = applyAgentEvent(
      live,
      { type: 'text_delta', session_id: RUNNING, message_id: MSG_2, delta: 'Partial answer' },
      NOW + 5,
    );
    // Half a second later the host persisted only the user message.
    const persisted = [userMessage('u1', 'Run a long command', NOW, RUNNING)];
    const persistedTurns = stateFromSnapshot(
      snapshot({ session: session({ id: RUNNING }), messages: persisted }),
    ).turns;
    const merged = mergeLiveTurns(persisted, persistedTurns, live);
    expect(merged.turns).toHaveLength(1);
    expect(merged.turns[0].request?.id).toBe('u1');
    expect(merged.turns[0].request?.text).toBe('Run a long command');
    expect(
      merged.turns[0].blocks.map((block) => (block.kind === 'text' ? block.text : '')),
    ).toEqual(['Partial answer']);
    expect(merged.streamingTurnId).toBe('turn-u1');
  });

  it('overlays live diff/duration/status and stop notices after a hidden finish', () => {
    const persisted = persistedTwoStepMessages();
    const persistedTurns = stateFromSnapshot(
      snapshot({ session: session({ id: RUNNING }), messages: persisted }),
    ).turns;
    // Hidden cache finishes (cancelled after call-1 produced a diff). Its
    // blocks/tools came from the same persisted snapshot plus live extras.
    let live = stateFromSnapshot(
      snapshot({
        busy: true,
        running_session_id: RUNNING,
        session: session({ id: RUNNING }),
        sessions: [session({ id: RUNNING })],
        messages: persisted,
      }),
    );
    live = applyAgentEvent(
      live,
      {
        type: 'tool_call_completed',
        session_id: RUNNING,
        message_id: MSG_1,
        call_id: 'call-1',
        name: 'bash',
        output: 'slept',
        is_error: false,
        truncated: false,
        diff: '--- a/x\n+++ b/x\n',
      },
      NOW + 25,
    );
    live = applyAgentEvent(
      live,
      { type: 'turn_finished', session_id: RUNNING, steps: 1, reason: 'cancelled' },
      NOW + 40,
    );
    const merged = mergeLiveTurns(persisted, persistedTurns, live);
    const turn = merged.turns[0];
    expect(turn.status).toBe('cancelled');
    expect(turn.notices.map((notice) => notice.text)).toContain(
      'Stopped — partial transcript kept.',
    );
    const tool = turn.tools.find((entry) => entry.callId === 'call-1');
    expect(tool?.diff).toBe('--- a/x\n+++ b/x\n');
    // Persisted blocks are not duplicated by the live copy.
    expect(turn.blocks.filter((block) => block.kind === 'text')).toHaveLength(1);
    expect(merged.streamingTurnId).toBeNull();
  });

  it('keeps a pending optimistic steer as its own live-only turn and never duplicates an injected one', () => {
    // Live: current turn plus an accepted steer that has not been injected.
    let live = stateFromSnapshot(
      snapshot({
        busy: true,
        running_session_id: RUNNING,
        session: session({ id: RUNNING }),
        sessions: [session({ id: RUNNING })],
        messages: [],
      }),
    );
    live = beginOptimisticTurn(live, 'Run a long command', NOW, []);
    live = beginSteerTurn(
      live,
      { messageId: STEERED_MSG, text: 'Also check the logs' },
      NOW + 5,
    );

    // Mid-turn: the persisted transcript only has the user message.
    const midPersisted = [userMessage('u1', 'Run a long command', NOW, RUNNING)];
    const midTurns = stateFromSnapshot(
      snapshot({ session: session({ id: RUNNING }), messages: midPersisted }),
    ).turns;
    const pendingMerged = mergeLiveTurns(midPersisted, midTurns, live);
    expect(pendingMerged.turns.map((turn) => turn.request?.text)).toEqual([
      'Run a long command',
      'Also check the logs',
    ]);
    const pendingTurn = pendingMerged.turns[1];
    expect(pendingTurn.steerPending).toBe(true);
    expect(pendingTurn.request?.id).toBe(STEERED_MSG);

    // After injection the steer is persisted too; merging must not duplicate it.
    const injectedPersisted: MessageDto[] = [
      ...midPersisted,
      assistantMessage(MSG_1, [textPart('First step.')], NOW + 10, RUNNING),
      userMessage(STEERED_MSG, 'Also check the logs', NOW + 20, RUNNING),
    ];
    const injectedTurns = stateFromSnapshot(
      snapshot({ session: session({ id: RUNNING }), messages: injectedPersisted }),
    ).turns;
    const injectedLive: WorkbenchState = {
      ...live,
      turns: live.turns.map((turn) =>
        turn.id === `turn-${STEERED_MSG}` ? { ...turn, steerPending: false } : turn,
      ),
      streamingTurnId: `turn-${STEERED_MSG}`,
    };
    const injectedMerged = mergeLiveTurns(injectedPersisted, injectedTurns, injectedLive);
    expect(injectedMerged.turns.map((turn) => turn.id)).toEqual([
      'turn-u1',
      `turn-${STEERED_MSG}`,
    ]);
    expect(injectedMerged.turns[1].steerPending).toBeUndefined();
    expect(injectedMerged.turns[1].request?.id).toBe(STEERED_MSG);
    expect(injectedMerged.streamingTurnId).toBe(`turn-${STEERED_MSG}`);
  });

  it('carries only live extras (todos, diagnostics, alerts, selection) through the overlay', () => {
    const board = stateFromSnapshot(snapshot({ session: session({ id: RUNNING }) }));
    const live: WorkbenchState = {
      ...board,
      todos: [{ id: 't1', content: 'Check logs', status: 'in_progress' }],
      diagnostics: { 'src/lib.rs': [] },
      alerts: [{ id: 'a1', kind: 'warning', text: 'hidden warning' }],
      ledgerNotices: [{ id: 'n1', kind: 'info', text: 'hidden notice' }],
      selectedToolCallId: 'call-2',
    };
    const overlaid = overlayLiveSessionExtras(board, live);
    expect(overlaid.todos).toEqual(live.todos);
    expect(overlaid.diagnostics).toEqual(live.diagnostics);
    expect(overlaid.alerts).toEqual(live.alerts);
    expect(overlaid.ledgerNotices).toEqual(live.ledgerNotices);
    expect(overlaid.selectedToolCallId).toBe('call-2');
    expect(overlaid.turns).toEqual(board.turns);
  });
});

describe('sessionWorkspaceDiffersFrom (T64 cross-workspace routing)', () => {
  const current = (overrides: Partial<Parameters<typeof sessionWorkspaceDiffersFrom>[1]> = {}) => ({
    workspacePath: '/work/a',
    activeSessionId: 'a-active',
    activeSession: { id: 'a-active' },
    sessionIds: ['a-active', 'a-other'],
    overviewSessions: [
      { id: 'a-active', workspace_path: '/work/a' },
      { id: 'a-other', workspace_path: '/work/a' },
      { id: 'b-session', workspace_path: '/work/b' },
    ],
    hiddenSession: null,
    ...overrides,
  });

  it('returns false for the displayed workspace sessions (active or listed)', () => {
    expect(sessionWorkspaceDiffersFrom('a-active', current())).toBe(false);
    expect(sessionWorkspaceDiffersFrom('a-other', current())).toBe(false);
    // A session in the current workspace overview is still local.
    expect(
      sessionWorkspaceDiffersFrom(
        'a-overview',
        current({
          sessionIds: ['a-active'],
          overviewSessions: [{ id: 'a-overview', workspace_path: '/work/a' }],
        }),
      ),
    ).toBe(false);
  });

  it('returns true when the overview places the target in another workspace', () => {
    expect(sessionWorkspaceDiffersFrom('b-session', current())).toBe(true);
    // Even when the displayed workspace has no sessions yet.
    expect(
      sessionWorkspaceDiffersFrom(
        'b-session',
        current({ activeSessionId: null, activeSession: null, sessionIds: [] }),
      ),
    ).toBe(true);
  });

  it('falls back to the hidden running cache when the overview has not loaded', () => {
    expect(
      sessionWorkspaceDiffersFrom(
        'run-1',
        current({
          workspacePath: '/work/b',
          sessionIds: ['b-active'],
          activeSessionId: 'b-active',
          activeSession: { id: 'b-active' },
          overviewSessions: [],
          hiddenSession: { sessionId: 'run-1', workspacePath: '/work/a' },
        }),
      ),
    ).toBe(true);
    expect(
      sessionWorkspaceDiffersFrom(
        'run-1',
        current({
          sessionIds: ['a-other'],
          activeSessionId: 'a-other',
          activeSession: { id: 'a-other' },
          overviewSessions: [],
          hiddenSession: { sessionId: 'run-1', workspacePath: '/work/a' },
        }),
      ),
    ).toBe(false);
  });

  it('returns false for unknown ids so the normal open path reports the error', () => {
    expect(sessionWorkspaceDiffersFrom('missing', current())).toBe(false);
    expect(sessionWorkspaceDiffersFrom('missing', current({ overviewSessions: [] }))).toBe(false);
  });
});
