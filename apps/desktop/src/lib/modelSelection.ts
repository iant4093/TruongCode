import type { AgentMode, EffortTarget, NewThreadSelection, SessionDto, WorkspaceSnapshot } from '../contract';
import { agentAvailable } from './agents';
import { offersEffort, selectableVariants, type ModelEffort, type ModelPreset } from './modelPresets';
import { sessionDescendants } from './sessionTree';
import type { WorkbenchState } from './workbench';
import type { DraftChoice } from './workspaceDrafts';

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
  const owned = sessionDescendants(sessions, [id]);
  return (legacy !== null && owned.has(legacy)) || !!running?.some((turn) => owned.has(turn));
}

/** Older snapshots can report a background turn as busy even when no
 * session owns the current draft. An optimistic send still locks the picker. */
export function selectionBusy(board: WorkbenchState): boolean {
  return board.busy && !(board.activeSessionId === null && !board.streamingTurnId && board.runningSessionId);
}

export function selectionDisabledReason(board: WorkbenchState): string | undefined {
  if (!board.workspacePath.trim() || !board.modelId.trim() || !board.agent.trim() ||
      !primary(board.activeSessionId, board.activeSession, board.mode)) return 'Open a primary chat';
  if (selectionBusy(board) || board.cancelling || runningTurn(
    board.activeSessionId, board.sessions, board.runningSessionIds, board.runningSessionId,
  )) return 'Finish the running turn first';
}

export function matchesReply(snapshot: WorkspaceSnapshot, target: EffortTarget, mode: AgentMode): boolean {
  const busy = snapshot.busy && !(target.session_id === null && snapshot.running_session_id);
  return !busy && snapshot.mode === mode && snapshot.workspace_path === target.workspace &&
    primary(target.session_id, snapshot.session, mode) &&
    !runningTurn(target.session_id, snapshot.sessions, snapshot.running_session_ids, snapshot.running_session_id);
}

export type SelectionRequest =
  | { kind: 'model'; model: string; provider?: string; preset?: ModelPreset | ModelEffort }
  | { kind: 'agent'; agent: string }
  | { kind: 'restore'; selection: NewThreadSelection };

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

/** Restore once per matching unsent draft. Text-only drafts that inherited
 * defaults do not need to rebuild the display runtime. */
export function draftSelection(board: WorkbenchState, choice: DraftChoice | undefined): ModelSelection | null {
  if (!choice || board.activeSessionId !== null || board.activeSession !== null) return null;
  const { modelId, baselineModelId, agent, effort, effectiveModelId } = choice;
  if (!effort && ((agent === 'build' && modelId === baselineModelId) ||
      (agent === board.agent && modelId === baseModel(board)))) return null;
  const selection: NewThreadSelection = { model_id: modelId, agent };
  if (effort !== undefined) {
    if (!effectiveModelId) return null;
    selection.effective_model_id = effectiveModelId;
    selection.effort = effort;
  }
  const pending: ModelSelection = {
    request: { kind: 'restore', selection },
    target: { session_id: null, workspace: board.workspacePath, agent: board.agent, model: board.modelId },
    mode: board.mode, baseModel: baseModel(board), restoring: true,
  };
  return ownsSelection(board, pending) ? pending : null;
}

export function ownsSelection(board: WorkbenchState, pending: ModelSelection): boolean {
  const { target, mode, request } = pending;
  if (board.activeSessionId !== target.session_id || board.workspacePath !== target.workspace ||
      board.modelId !== target.model || board.agent !== target.agent || board.mode !== mode ||
      baseModel(board) !== pending.baseModel || selectionDisabledReason(board)) return false;
  if (request.kind === 'restore') {
    return pending.restoring && target.session_id === null &&
      board.models.some((row) => row.id === request.selection.model_id) &&
      (request.selection.agent === 'build' || mode !== 'explore') &&
      agentAvailable(request.selection.agent, board.agents);
  }
  if (request.kind === 'agent') {
    return mode !== 'explore' && request.agent !== board.agent &&
      agentAvailable(request.agent, board.agents);
  }
  const { model, preset } = request;
  // Picking the shown model explicitly resets a custom primary to Build.
  if (board.agent === 'build' && board.modelId === model &&
      (!preset || board.reasoningEffort === preset.effort)) return false;
  if (preset && !preset.slot && (request.provider !== preset.provider ||
      !offersEffort(board.models, model, preset.provider, preset.effort ?? 'default'))) return false;
  const row = board.models.find((entry) => entry.id === model);
  return !!row && (request.provider === undefined || row.provider === request.provider) &&
    (!preset || (preset.modelId === model && row.provider === preset.provider));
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
  const restored = request.kind === 'restore' ? request.selection : undefined;
  if (restored?.effective_model_id && snapshot.model_id !== restored.effective_model_id) return board;
  const base = request.kind === 'model' ? request.model : restored?.model_id ?? pending.baseModel;
  const agent = request.kind === 'agent' ? request.agent : restored?.agent ?? 'build';
  const override = agent === 'build' ? null : board.agents.find((row) => row.name === agent)?.model;
  // The host may deliberately use Automatic when an agent's provider is
  // unavailable. It cannot substitute any model other than the chat base.
  if ((snapshot.agent ?? 'build') !== agent ||
      (snapshot.model_id !== base && snapshot.model_id !== override) ||
      (snapshot.session && snapshot.session.model_id !== base) ||
      (snapshot.base_model_id !== undefined && snapshot.base_model_id !== base)) return board;
  if (request.kind === 'model' && request.provider !== undefined &&
      snapshot.models.find((row) => row.id === base)?.provider !== request.provider) return board;
  if (request.kind === 'model' && request.preset) {
    const { effort, provider } = request.preset;
    if (snapshot.reasoning_effort !== effort ||
        !snapshot.models.some((row) => row.id === base && row.provider === provider)) return board;
    if (!request.preset.slot && (!offersEffort(snapshot.models, base, provider, effort ?? 'default') ||
        !selectableVariants(snapshot.reasoning_variants) ||
        !snapshot.reasoning_variants.some((v) => v.id === (effort ?? 'default')))) return board;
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
    // An ID is still needed for a later explicit switch. Only this reply's
    // inventory can make the ID visible or eligible for sending.
    agents: snapshot.agents ?? [],
    reasoningEffort: snapshot.reasoning_effort,
    reasoningVariants: snapshot.reasoning_variants,
    warnings: snapshot.warnings,
    contextHistory: snapshot.context_policy
      ? { ...board.contextHistory, policy: snapshot.context_policy }
      : board.contextHistory,
  };
}
