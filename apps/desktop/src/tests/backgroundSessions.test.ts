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
  sameWorkspaceRunningIdsFor,
  sessionWorkspaceDiffersFrom,
} from '../lib/backgroundSessions';
import {
  adoptSentSession,
  applyAgentEvent,
  beginOptimisticTurn,
  beginSteerTurn,
  markSessionRunning,
  rollbackOptimisticTurn,
  runningSessionIdsOf,
  stateFromSessionDetail,
  stateFromSnapshot,
  type WorkbenchState,
} from '../lib/workbench';
import { displayedWorkerOwner, sameWorkerOwner, workerOwner } from '../lib/workerActivity';
import { workerParentId } from '../lib/workerTranscript';
import { buildInboxModel, resolveInboxWaitingSignals } from '../lib/inbox';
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

  it('keeps a later hidden title for the same owner without reusing another chat or its model', () => {
    const board = stateFromSnapshot(snapshot({ session: session({ id: RUNNING }) }));
    const later = session({ id: RUNNING, title: 'Changed while hidden', updated_at: NOW, mode: 'plan', model_id: 'older' });
    const restored = overlayLiveSessionExtras(board, { ...board, activeSession: later });
    expect(restored.activeSession).toEqual({ ...board.activeSession, title: later.title, updated_at: NOW });
    expect(restored.sessions[0]).toEqual(restored.activeSession);
    const changed = { ...board, activeSession: later };
    for (const foreign of [
      { ...changed, workspacePath: '/work/other' },
      { ...changed, activeSessionId: VIEWED },
      { ...board, activeSession: { ...later, parent_id: VIEWED } },
      { ...board, activeSession: { ...later, created_at: later.created_at + 1 } },
    ]) expect(overlayLiveSessionExtras(board, foreign)).toBe(board);
    expect(overlayLiveSessionExtras(restored, board).activeSession).toBe(restored.activeSession);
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


describe('concurrent turns (T70)', () => {
  const RUN_A = 'run-a';
  const RUN_B = 'run-b';
  const IDLE_C = 'idle-c';

  const detail = (
    overrides: Partial<{
      id: string;
      busy: boolean;
      running: string | null;
      runningIds: string[] | undefined;
      messages: MessageDto[];
    }> = {},
  ) => ({
    session: session({ id: overrides.id ?? IDLE_C }),
    messages: overrides.messages ?? [],
    model_id: 'claude-sonnet-4-5',
    mode: 'build' as const,
    reasoning_effort: null,
    reasoning_variants: [{ id: 'default' as const, label: 'Default' }],
    busy: overrides.busy ?? false,
    running_session_id: overrides.running === undefined ? RUN_A : overrides.running,
    ...(overrides.runningIds === undefined
      ? {}
      : { running_session_ids: overrides.runningIds }),
  });

  it('hydrates every running id and derives per-displayed busy/streaming', () => {
    const viewingIdle = stateFromSnapshot(
      snapshot({
        busy: false,
        running_session_id: RUN_A,
        running_session_ids: [RUN_A, RUN_B],
        session: session({ id: IDLE_C }),
        sessions: [session({ id: RUN_A }), session({ id: RUN_B }), session({ id: IDLE_C })],
        messages: [userMessage('c1', 'Idle prompt', NOW, IDLE_C)],
      }),
      undefined,
      { fresh: true },
    );
    expect(viewingIdle.runningSessionIds).toEqual([RUN_A, RUN_B]);
    expect(viewingIdle.runningSessionId).toBe(RUN_A);
    expect(viewingIdle.busy).toBe(false);
    expect(viewingIdle.streamingTurnId).toBeNull();
    expect(viewingIdle.turns[0].status).toBe('completed');

    const viewingRunning = stateFromSnapshot(
      snapshot({
        busy: true,
        running_session_id: RUN_A,
        running_session_ids: [RUN_A, RUN_B],
        session: session({ id: RUN_A }),
        sessions: [session({ id: RUN_A }), session({ id: RUN_B })],
        messages: [userMessage('a1', 'Slow A', NOW, RUN_A)],
      }),
      undefined,
      { fresh: true },
    );
    expect(viewingRunning.busy).toBe(true);
    expect(viewingRunning.runningSessionIds).toEqual([RUN_A, RUN_B]);
    expect(viewingRunning.streamingTurnId).toBe('turn-a1');
    expect(viewingRunning.turns[0].status).toBe('streaming');
  });

  it('ends only a background turn: the displayed turn stays busy and other permissions remain', () => {
    let state = stateFromSnapshot(
      snapshot({
        busy: true,
        running_session_id: RUN_B,
        running_session_ids: [RUN_A, RUN_B],
        session: session({ id: RUN_B }),
        sessions: [session({ id: RUN_A }), session({ id: RUN_B })],
        messages: [userMessage('b1', 'Slow B', NOW, RUN_B)],
      }),
      undefined,
      { fresh: true },
    );
    state = {
      ...state,
      permissions: [
        permission({ id: 'p-a', session_id: RUN_A }),
        permission({ id: 'p-b', session_id: RUN_B }),
      ],
    };
    const next = applyAgentEvent(
      state,
      { type: 'turn_finished', session_id: RUN_A, steps: 2, reason: 'completed' },
      NOW + 10,
    );
    expect(next.runningSessionIds).toEqual([RUN_B]);
    expect(next.runningSessionId).toBe(RUN_B);
    expect(next.busy).toBe(true);
    expect(next.streamingTurnId).toBe('turn-b1');
    expect(next.permissions.map((entry) => entry.id)).toEqual(['p-b']);
    expect(next.turns[0].status).toBe('streaming');
  });

  it('ends the displayed turn while another session keeps running (busy=false, other id retained)', () => {
    let state = stateFromSnapshot(
      snapshot({
        busy: true,
        running_session_id: RUN_A,
        running_session_ids: [RUN_A, RUN_B],
        session: session({ id: RUN_A }),
        sessions: [session({ id: RUN_A }), session({ id: RUN_B })],
        messages: [userMessage('a1', 'Slow A', NOW, RUN_A)],
      }),
      undefined,
      { fresh: true },
    );
    state = {
      ...state,
      permissions: [
        permission({ id: 'p-a', session_id: RUN_A }),
        permission({ id: 'p-b', session_id: RUN_B }),
      ],
    };
    const next = applyAgentEvent(
      state,
      { type: 'turn_finished', session_id: RUN_A, steps: 2, reason: 'completed' },
      NOW + 10,
    );
    expect(next.busy).toBe(false);
    expect(next.runningSessionIds).toEqual([RUN_B]);
    expect(next.runningSessionId).toBe(RUN_B);
    expect(next.turns[0].status).toBe('completed');
    expect(next.streamingTurnId).toBeNull();
    expect(next.permissions.map((entry) => entry.id)).toEqual(['p-b']);
  });

  it('optimistic send in an idle displayed session adds only that session; rollback removes only it', () => {
    const base = stateFromSnapshot(
      snapshot({
        busy: false,
        running_session_id: RUN_A,
        running_session_ids: [RUN_A],
        session: session({ id: IDLE_C }),
        sessions: [session({ id: RUN_A }), session({ id: IDLE_C })],
      }),
      undefined,
      { fresh: true },
    );
    expect(base.busy).toBe(false);
    const optimistic = beginOptimisticTurn(base, 'Start C while A runs', NOW);
    expect(optimistic.busy).toBe(true);
    expect(optimistic.runningSessionIds).toEqual([RUN_A, IDLE_C]);
    expect(optimistic.runningSessionId).toBe(IDLE_C);
    const turnId = optimistic.turns[optimistic.turns.length - 1]?.id ?? '';
    const rolled = rollbackOptimisticTurn(optimistic, turnId);
    expect(rolled.busy).toBe(false);
    expect(rolled.runningSessionIds).toEqual([RUN_A]);
    expect(rolled.runningSessionId).toBe(RUN_A);
  });

  it('adoptSentSession adds the created session while keeping other running sessions', () => {
    // A fresh draft (no active session) sent while A runs creates a new session.
    const base = stateFromSnapshot(
      snapshot({
        busy: false,
        running_session_id: RUN_A,
        running_session_ids: [RUN_A],
        session: null,
        sessions: [session({ id: RUN_A })],
        messages: [],
      }),
      undefined,
      { fresh: true },
    );
    expect(base.activeSessionId).toBeNull();
    const optimistic = beginOptimisticTurn(base, 'Create new thread', NOW);
    const adopted = adoptSentSession(optimistic, 'new-session', NOW);
    expect(adopted.activeSessionId).toBe('new-session');
    expect(adopted.busy).toBe(true);
    expect(adopted.runningSessionIds).toEqual([RUN_A, 'new-session']);
    expect(adopted.runningSessionId).toBe('new-session');
    expect(runningSessionIdsOf(adopted)).toEqual([RUN_A, 'new-session']);
  });

  it('markSessionRunning records a hidden auto-drained turn without touching the display', () => {
    const base = stateFromSnapshot(
      snapshot({
        busy: false,
        running_session_id: null,
        running_session_ids: [],
        session: session({ id: IDLE_C }),
        sessions: [session({ id: IDLE_C })],
      }),
      undefined,
      { fresh: true },
    );
    const marked = markSessionRunning(base, RUN_A);
    expect(marked.activeSessionId).toBe(IDLE_C);
    expect(marked.busy).toBe(false);
    expect(marked.runningSessionIds).toEqual([RUN_A]);
    expect(marked.runningSessionId).toBe(RUN_A);
    // Idempotent.
    expect(markSessionRunning(marked, RUN_A)).toBe(marked);
  });

  it('keeps other running sessions permissions across a display switch but drops stale ones', () => {
    const runningState: WorkbenchState = {
      ...stateFromSnapshot(
        snapshot({
          busy: true,
          running_session_id: RUN_A,
          running_session_ids: [RUN_A],
          session: session({ id: RUN_A }),
          sessions: [session({ id: RUN_A })],
        }),
        undefined,
        { fresh: true },
      ),
      permissions: [permission({ id: 'p-a', session_id: RUN_A })],
    };
    const switched = stateFromSessionDetail(
      runningState,
      detail({ id: IDLE_C, busy: false, running: RUN_A, runningIds: [RUN_A], messages: [] }),
    );
    expect(switched.activeSessionId).toBe(IDLE_C);
    expect(switched.busy).toBe(false);
    expect(switched.runningSessionIds).toEqual([RUN_A]);
    expect(switched.runningSessionId).toBe(RUN_A);
    expect(switched.permissions.map((entry) => entry.id)).toEqual(['p-a']);

    // When the old session is no longer running its leftover prompt is stale.
    const stale = stateFromSessionDetail(
      { ...runningState, runningSessionIds: [], busy: false },
      detail({ id: IDLE_C, busy: false, running: null, runningIds: [], messages: [] }),
    );
    expect(stale.permissions).toEqual([]);
  });

  it('shows every running session as a Working row and all waiting roots in Needs attention', () => {
    const sessions = [
      session({ id: RUN_A, title: 'Run A' }),
      session({ id: RUN_B, title: 'Run B' }),
      session({ id: IDLE_C, title: 'Idle C' }),
    ];
    const base = {
      sessions,
      overview: { projects: [], sessions: [] },
      workspacePath: '/work/demo',
      pinnedIds: [],
      archivedIds: [],
      unreadIds: [],
      mutedIds: [],
      hiddenIds: [],
      pendingDeletedIds: [],
      activeSessionId: IDLE_C,
      runningSessionId: RUN_A,
      runningSessionIds: [RUN_A, RUN_B],
      drafts: {},
      newThreadDraft: null,
    };
    const working = buildInboxModel({
      ...base,
      waiting: resolveInboxWaitingSignals({
        sessions,
        runningSessionIds: [RUN_A, RUN_B],
        sources: [],
      }),
    });
    expect(working.working.map((row) => row.session.id)).toEqual([RUN_A, RUN_B]);
    expect(working.needs).toEqual([]);

    const waiting = resolveInboxWaitingSignals({
      sessions,
      runningSessionIds: [RUN_A, RUN_B],
      sources: [
        { sessionId: RUN_A, kind: 'approval' },
        { sessionId: RUN_B, kind: 'question' },
      ],
    });
    expect(waiting).toEqual([
      { sessionId: RUN_A, kind: 'approval' },
      { sessionId: RUN_B, kind: 'question' },
    ]);
    const needs = buildInboxModel({ ...base, waiting });
    expect(needs.needs.map((row) => row.session.id)).toEqual([RUN_A, RUN_B]);
    expect(needs.working).toEqual([]);
    for (const row of needs.needs) {
      expect(row.running).toBe(true);
    }
  });
});

it('rechecks running ownership against live hidden and overview locations with a stable workspace index', () => {
  const boardSessionIds = new Set([SESSION_ID, SESSION_ID, CHILD_SESSION_ID]);
  const hidden = new Map([[SESSION_ID_2, { workspacePath: '/work/other' }]]);
  const options = {
    boardSessionIds, hidden, workspacePath: '/work/demo', activeSessionId: SESSION_ID,
    runningSessionIds: [SESSION_ID_2],
  };
  const resolve = (changes: Partial<typeof options> = {}) => sameWorkspaceRunningIdsFor({ ...options, ...changes });
  expect(resolve()).toEqual([]);
  expect(resolve({ activeSessionId: SESSION_ID_2 })).toEqual([SESSION_ID_2]);
  expect(resolve({ runningSessionIds: [CHILD_SESSION_ID, SESSION_ID_2] })).toEqual([CHILD_SESSION_ID]);
  expect(resolve({ runningSessionIds: [] })).toEqual([]);
  hidden.set(SESSION_ID_2, { workspacePath: '/work/demo/' });
  expect(resolve()).toEqual([SESSION_ID_2]);
  expect(sameWorkspaceRunningIdsFor({
    ...options, overviewSessions: [{ id: SESSION_ID_2, workspace_path: '/work/other' }],
  })).toEqual([]);
  hidden.set(SESSION_ID_2, { workspacePath: '/work/other' });
  expect(resolve()).toEqual([]);
  hidden.delete(SESSION_ID_2);
  expect(resolve()).toEqual([SESSION_ID_2]);
  expect(boardSessionIds).toEqual(new Set([SESSION_ID, CHILD_SESSION_ID]));
});

it('shows the live worker owner and invalidates stale parent, running, tab and turn identities', () => {
  const board = stateFromSnapshot(snapshot({
    busy: true, running_session_id: SESSION_ID, running_session_ids: [SESSION_ID],
  }));
  const display = (current: WorkbenchState) => displayedWorkerOwner(current, 1, 'tab', workerParentId(current));
  const original = display(board)!;
  expect(original.target.chat.session_id).toBe(SESSION_ID);
  expect(original).toEqual(workerOwner(board, 1, 'tab'));
  expect(sameWorkerOwner(original, workerOwner(board, 1, 'next'))).toBe(false);
  expect(sameWorkerOwner(original, workerOwner(board, 2, 'tab'))).toBe(false);
  for (const change of [
    { sessions: [...board.sessions, session({ parent_id: SESSION_ID_2 })] },
    { sessions: [...board.sessions, session({ parent_id: '' })] },
    { activeSession: session({ parent_id: SESSION_ID_2 }) },
    { runningSessionIds: [SESSION_ID_2] }, { runningSessionId: SESSION_ID_2 },
    { busy: false }, { cancelling: true }, { streamingTurnId: 'new-turn' },
  ]) {
    const current = { ...board, ...change };
    const live = workerOwner(current, 1, 'tab');
    expect(display(current)).toEqual(live);
    expect(sameWorkerOwner(original, live)).toBe(false);
  }
});
