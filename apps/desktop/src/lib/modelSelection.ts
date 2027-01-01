import type { AgentMode, EffortTarget, ModelFallbackInput, NewThreadSelection, PickerReceipt, SessionDetail, SessionDto, WorkspaceSnapshot } from '../contract';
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

const digest = /^[0-9a-f]{64}$/;

/** Keep absence distinct from a failed or malformed native review. A
 * session detail adopts a new owner but cannot replace the model catalog. */
export function readPicker(
  raw: WorkspaceSnapshot['picker'], previous?: WorkspaceSnapshot['picker'], detail = false,
): WorkspaceSnapshot['picker'] {
  if (raw === undefined && previous === undefined) return;
  if (!raw || typeof raw !== 'object' || Object.keys(raw).length !== 2 ||
      typeof raw.owner !== 'string' || !digest.test(raw.owner) ||
      typeof raw.catalog !== 'string' || !digest.test(raw.catalog) ||
      (detail && raw.catalog !== previous?.catalog)) return null;
  return { owner: raw.owner, catalog: raw.catalog };
}

export function samePicker(a: WorkbenchState['picker'], b: WorkbenchState['picker']): boolean {
  return a === b || (!!a && !!b && a.owner === b.owner && a.catalog === b.catalog);
}

export function pickerDisabledReason(board: WorkbenchState): string | undefined {
  if (board.picker === null) return 'Refresh this chat before choosing a model';
  return selectionDisabledReason(board);
}

export function matchesReply(
  snapshot: WorkspaceSnapshot, target: EffortTarget, mode: AgentMode, picker?: PickerReceipt, restoring = false,
): boolean {
  const next = readPicker(snapshot.picker, picker);
  if (next === null || next?.catalog !== picker?.catalog ||
      (picker && !restoring && next?.owner === picker.owner)) return false;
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
  fallback?: ModelFallbackInput;
  picker?: PickerReceipt;
  target: EffortTarget;
  sessionCreatedAt: number | null;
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
  return samePicker(before.picker, after.picker) && before.workspacePath === after.workspacePath &&
    before.activeSessionId === after.activeSessionId &&
    before.activeSession?.id === after.activeSession?.id &&
    before.activeSession?.created_at === after.activeSession?.created_at &&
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
    request: { kind: 'restore', selection }, picker: board.picker ?? undefined,
    target: { session_id: null, workspace: board.workspacePath, agent: board.agent, model: board.modelId },
    sessionCreatedAt: null, mode: board.mode, baseModel: baseModel(board), restoring: true,
  };
  return ownsSelection(board, pending) ? pending : null;
}

export function uniqueModel(models: WorkbenchState['models'], id: string) {
  const matches = models.filter((row) => row.id === id);
  return matches.length === 1 ? matches[0] : undefined;
}

/** The open session may be outside the sidebar page, but a listed row
 * cannot contradict it or claim the same id twice. */
export function consistentSessionRow(snapshot: WorkspaceSnapshot): boolean {
  const session = snapshot.session;
  if (!session) return true;
  const listed = snapshot.sessions.filter((row) => row.id === session.id);
  return listed.length <= 1 && listed.every((row) => row.created_at === session.created_at &&
    row.parent_id === session.parent_id && row.model_id === session.model_id);
}

export interface ModelFallback {
  workspace: string;
  session: string;
  createdAt: number;
  saved: string;
  displayed: string;
  provider: string;
}

/** Capture only explicit Build replies. Hydration supplies Build on older
 * hosts and loses the snapshot's pre-override model, so check those here. */
export function captureModelFallback(
  workspace: string, source: WorkspaceSnapshot | SessionDetail, models: WorkbenchState['models'],
): ModelFallback | undefined {
  const { session, model_id: displayed } = source;
  if (!session || session.parent_id !== null || !Number.isSafeInteger(session.created_at) ||
      session.created_at <= 0 || source.agent !== 'build' || session.mode !== source.mode ||
      source.mode === 'explore' || source.busy !== false || session.model_id === displayed ||
      !session.model_id?.trim() || session.model_id !== session.model_id.trim() ||
      !displayed?.trim() || displayed !== displayed.trim() || models.some((row) => row.id === session.model_id)) return;
  if ('workspace_path' in source && (source.base_model_id !== displayed || !consistentSessionRow(source))) return;
  const route = uniqueModel(models, displayed);
  if (!route?.provider?.trim()) return;
  return {
    workspace, session: session.id, createdAt: session.created_at,
    saved: session.model_id, displayed, provider: route.provider,
  };
}

export function hasModelFallback(board: WorkbenchState): boolean {
  const fallback = board.modelFallback;
  if (!fallback || board.workspacePath !== fallback.workspace || board.activeSessionId !== fallback.session ||
      board.activeSession?.created_at !== fallback.createdAt || board.activeSession.model_id !== fallback.saved ||
      board.agent !== 'build' || board.modelId !== fallback.displayed || board.streamingTurnId ||
      pickerDisabledReason(board)) return false;
  return !board.models.some((row) => row.id === fallback.saved) &&
    uniqueModel(board.models, fallback.displayed)?.provider === fallback.provider;
}

/** Only a deliberate pick of the displayed Build route can save it in
 * place of an unavailable model. Never infer this from a legacy reply. */
export function fallbackSelection(
  board: WorkbenchState, request: SelectionRequest,
): ModelFallbackInput | undefined {
  const shown = board.modelFallback;
  if (!shown || request.kind !== 'model' || request.preset || request.model !== shown.displayed ||
      request.provider !== shown.provider || !hasModelFallback(board)) return;
  return { created_at: shown.createdAt, saved_model: shown.saved, provider: shown.provider };
}

export function ownsSelection(board: WorkbenchState, pending: ModelSelection): boolean {
  const { target, mode, request, sessionCreatedAt } = pending;
  if ((board.activeSession?.created_at ?? null) !== sessionCreatedAt ||
      (target.session_id !== null && !Number.isSafeInteger(sessionCreatedAt))) return false;
  if (board.activeSessionId !== target.session_id || board.workspacePath !== target.workspace ||
      board.modelId !== target.model || board.agent !== target.agent || board.mode !== mode ||
      baseModel(board) !== pending.baseModel || !samePicker(board.picker, pending.picker) || pickerDisabledReason(board)) return false;
  if (pending.fallback) {
    const current = fallbackSelection(board, request);
    if (!current || pending.restoring || pending.fallback.created_at !== current.created_at ||
        pending.fallback.saved_model !== current.saved_model || pending.fallback.provider !== current.provider) return false;
  }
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
  if (!pending.fallback && board.agent === 'build' && board.modelId === model &&
      (!preset || board.reasoningEffort === preset.effort)) return false;
  if (preset && !preset.slot && (request.provider !== preset.provider ||
      !offersEffort(board.models, model, preset.provider, preset.effort ?? 'default'))) return false;
  const row = uniqueModel(board.models, model);
  return !!row?.provider && (request.provider === undefined || row.provider === request.provider) &&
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
  if (!ownsSelection(board, pending) || !matchesReply(snapshot, target, mode, pending.picker, pending.restoring) ||
      (pending.picker && !consistentSessionRow(snapshot)) ||
      (snapshot.session?.created_at ?? null) !== pending.sessionCreatedAt) return board;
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
  if (pending.fallback && (snapshot.agent !== 'build' || snapshot.base_model_id !== base ||
      !consistentSessionRow(snapshot))) return board;
  if (request.kind === 'model') {
    const provider = request.provider ?? request.preset?.provider ?? uniqueModel(board.models, base)?.provider;
    if (!provider || uniqueModel(snapshot.models, base)?.provider !== provider) return board;
  }
  if (request.kind === 'model' && request.preset) {
    const { effort, provider } = request.preset;
    if (snapshot.reasoning_effort !== effort) return board;
    if (!request.preset.slot && (!offersEffort(snapshot.models, base, provider, effort ?? 'default') ||
        !selectableVariants(snapshot.reasoning_variants) ||
        !snapshot.reasoning_variants.some((v) => v.id === (effort ?? 'default')))) return board;
  }

  const original = board.activeSession;
  const changed = original && original.model_id !== base ? { ...original, model_id: base } : original;
  return {
    ...board,
    modelId: snapshot.model_id,
    picker: snapshot.picker,
    modelFallback: undefined,
    draftModelId: changed ? undefined : base,
    agent,
    activeSession: changed,
    sessions: changed && changed !== original
      ? board.sessions.map((row) => row.id === changed.id && row.created_at === changed.created_at &&
        row.parent_id === changed.parent_id ? { ...row, model_id: base } : row)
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
