import { describe, expect, it } from 'vitest';
import { workerParentId } from '../lib/workerTranscript';
import { applyAgentEvent, initialState, stateFromSessionDetail } from '../lib/workbench';

describe('Worker transcript selection', () => {
  const discovered = applyAgentEvent(initialState(), {
    type: 'session_created', session_id: 'worker', parent_id: 'owner',
    title: 'Inspect', mode: 'build', workspace_path: '/demo', model_id: 'test', created_at: 1,
  });
  const worker = discovered.sessions[0];
  const owner = { ...worker, id: 'owner', parent_id: null, mode: 'explore' as const };

  it('keeps a new conversation or selected parent editable when a worker starts', () => {
    expect(workerParentId(discovered)).toBeNull();
    const board = { ...discovered, activeSession: owner, activeSessionId: owner.id };
    expect(workerParentId(board)).toBeNull();
    expect(workerParentId(board, worker.id)).toBe(owner.id);
  });

  it('follows the selected ID during hydration even before the sidebar settles', () => {
    const board = stateFromSessionDetail(discovered, {
      session: worker, messages: [], mode: worker.mode, model_id: worker.model_id,
      reasoning_effort: null, reasoning_variants: [], busy: false, running_session_id: null,
    });
    expect(workerParentId({ ...board, sessions: [] })).toBe(owner.id);
    expect(workerParentId({ ...board, activeSession: owner })).toBe(owner.id);
    expect(workerParentId({ ...board, activeSessionId: null })).toBeNull();
    expect(workerParentId({ ...board, activeSessionId: owner.id })).toBeNull();
  });
});
