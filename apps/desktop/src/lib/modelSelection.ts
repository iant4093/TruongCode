import type { AgentMode, EffortTarget, SessionDto, WorkspaceSnapshot } from '../contract';
import type { ModelPreset } from './modelPresets';
import type { WorkbenchState } from './workbench';

function primary(id: string | null, session: SessionDto | null, mode: AgentMode): boolean {
  return id === null ? session === null
    : !!id && session?.id === id && session.parent_id === null && session.mode === mode;
}

function runningTurn(
  id: string | null,
  sessions: SessionDto[],
  running: string[] | undefined,
  legacy: string | null,
): boolean {
  if (id === null || (!legacy && !running?.length)) return false;
  if (legacy === id || running?.includes(id)) return true;
  // A command may run in a child of this chat. Unrelated background turns
  // do not own these controls.
  return sessions.some((row) =>
    row.parent_id === id && (row.id === legacy || running?.includes(row.id)),
  );
}

export function selectionDisabledReason(board: WorkbenchState): string | undefined {
  if (!board.workspacePath.trim() || !board.modelId.trim() || !board.agent.trim() ||
      !primary(board.activeSessionId, board.activeSession, board.mode)) return 'Open a primary chat';
  if (board.busy || board.cancelling || runningTurn(
    board.activeSessionId, board.sessions, board.runningSessionIds, board.runningSessionId,
  )) return 'Finish the running turn first';
}

export function matchesReply(snapshot: WorkspaceSnapshot, target: EffortTarget, mode: AgentMode): boolean {
  return !snapshot.busy && snapshot.mode === mode && snapshot.workspace_path === target.workspace &&
    primary(target.session_id, snapshot.session, mode) &&
    !runningTurn(target.session_id, snapshot.sessions, snapshot.running_session_ids, snapshot.running_session_id);
}

export type SelectionRequest =
  | { kind: 'model'; model: string; preset?: ModelPreset }
  | { kind: 'agent'; agent: string };

export interface ModelSelection {
  request: SelectionRequest;
  target: EffortTarget;
  mode: AgentMode;
  baseModel: string;
  restoring: boolean;
}

/** The effective id can be an agent override. Only the underlying model
 * should be persisted as the draft's own model and restored via set_model. */
export function baseModel(board: WorkbenchState): string {
  return board.activeSession?.model_id ?? board.draftModelId ?? board.modelId;
}

export function sameSelectionOwner(before: WorkbenchState, after: WorkbenchState): boolean {
  return before.workspacePath === after.workspacePath && before.activeSessionId === after.activeSessionId &&
    before.activeSession?.id === after.activeSession?.id &&
    before.activeSession?.parent_id === after.activeSession?.parent_id &&
    before.agent === after.agent && before.modelId === after.modelId && before.mode === after.mode &&
    before.reasoningEffort === after.reasoningEffort && baseModel(before) === baseModel(after);
}

export function ownsSelection(board: WorkbenchState, pending: ModelSelection): boolean {
  const { target, mode, request } = pending;
  if (board.activeSessionId !== target.session_id || board.workspacePath !== target.workspace ||
      board.modelId !== target.model || board.agent !== target.agent || board.mode !== mode ||
      baseModel(board) !== pending.baseModel || selectionDisabledReason(board)) return false;
  if (request.kind === 'agent') {
    return mode !== 'explore' && request.agent !== board.agent &&
      (request.agent === 'build' || board.agents.some((row) => row.name === request.agent));
  }
  const { model, preset } = request;
  // Picking the shown model explicitly resets a custom primary to Build.
  if (board.agent === 'build' && board.modelId === model &&
      (!preset || board.reasoningEffort === preset.effort)) return false;
  return board.models.some((row) => row.id === model &&
    (!preset || (preset.modelId === model && row.provider === preset.provider)));
}

/** Reconcile only model-owned fields. In particular, a snapshot cannot
 * reinsert a deleted chat or replace a later rename, draft, turn or stop. */
export function applySelection(
  board: WorkbenchState,
  pending: ModelSelection,
  snapshot: WorkspaceSnapshot,
): WorkbenchState {
  const { request, target, mode } = pending;
  if (!ownsSelection(board, pending) || !matchesReply(snapshot, target, mode)) return board;
  const base = request.kind === 'model' ? request.model : pending.baseModel;
  const agent = request.kind === 'agent' ? request.agent : 'build';
  const override = agent === 'build' ? null : board.agents.find((row) => row.name === agent)?.model;
  // The host may deliberately use Automatic when an agent's provider is
  // unavailable. It cannot substitute any model other than the chat base.
  if ((snapshot.agent ?? 'build') !== agent ||
      (snapshot.model_id !== base && snapshot.model_id !== override) ||
      (snapshot.session && snapshot.session.model_id !== base) ||
      (snapshot.base_model_id !== undefined && snapshot.base_model_id !== base)) return board;
  if (request.kind === 'model' && request.preset) {
    const { effort, provider } = request.preset;
    if (snapshot.reasoning_effort !== effort ||
        !snapshot.models.some((row) => row.id === base && row.provider === provider)) return board;
  }

  const original = board.activeSession;
  const changed = original && original.model_id !== base ? { ...original, model_id: base } : original;
  return {
    ...board,
    modelId: snapshot.model_id,
    draftModelId: changed ? undefined : base,
    agent,
    activeSession: changed,
    sessions: changed && changed !== original
      ? board.sessions.map((row) => row.id === changed.id ? { ...row, model_id: base } : row)
      : board.sessions,
    models: snapshot.models,
    agents: snapshot.agents ?? board.agents,
    reasoningEffort: snapshot.reasoning_effort,
    reasoningVariants: snapshot.reasoning_variants,
    warnings: snapshot.warnings,
    contextHistory: snapshot.context_policy
      ? { ...board.contextHistory, policy: snapshot.context_policy }
      : board.contextHistory,
  };
}
