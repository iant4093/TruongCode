import type { AgentMode, EffortTarget, PickerReceipt, ReasoningEffort, WorkspaceSnapshot } from '../contract';
import { selectableVariants } from './modelPresets';
import { baseModel, consistentSessionRow, matchesReply, pickerDisabledReason, samePicker, uniqueModel } from './modelSelection';
import type { WorkbenchState } from './workbench';

export interface EffortSelection {
  picker?: PickerReceipt;
  target: EffortTarget;
  sessionCreatedAt: number | null;
  baseModel: string;
  provider: string;
  mode: AgentMode;
  previous: ReasoningEffort | null;
  effort: ReasoningEffort | null;
}

/** Bind callbacks to the rendered controls, even if the live state has
 * already switched to another chat before React updates the screen. */
export function effortOwner(board: WorkbenchState): Omit<EffortSelection, 'effort'> {
  return {
    picker: board.picker ?? undefined,
    target: {
      session_id: board.activeSessionId,
      workspace: board.workspacePath,
      agent: board.agent,
      model: board.modelId,
    },
    sessionCreatedAt: board.activeSession?.created_at ?? null,
    baseModel: baseModel(board),
    provider: uniqueModel(board.models, board.modelId)?.provider ?? '',
    mode: board.mode,
    previous: board.reasoningEffort,
  };
}

/** The effective model can differ from the saved one. Validate its own
 * list, including labels and the order used for keyboard cycling. */
function effortProvider(
  models: WorkbenchState['models'], id: string, variants: WorkbenchState['reasoningVariants'],
): string | undefined {
  const route = uniqueModel(models, id);
  if (!route?.provider?.trim() || route.provider.trim() !== route.provider ||
      !selectableVariants(variants) || !selectableVariants(route.reasoning_variants) ||
      variants.length !== route.reasoning_variants.length ||
      variants.some((variant, index) => variant.id !== route.reasoning_variants[index].id)) return;
  return route.provider;
}

export function effortDisabledReason(board: WorkbenchState): string | undefined {
  const disabled = pickerDisabledReason(board);
  if (disabled) return disabled;
  if (board.reasoningVariants.length <= 1) return 'This model has no reasoning variants';
  if (!effortProvider(board.models, board.modelId, board.reasoningVariants) ||
      (board.activeSession && !Number.isSafeInteger(board.activeSession.created_at)) ||
      !board.reasoningVariants.some((variant) => variant.id === (board.reasoningEffort ?? 'default'))) {
    return 'Check the model and its reasoning options';
  }
}

export function ownsEffortSelection(board: WorkbenchState, selection: EffortSelection): boolean {
  const { target, mode, previous, effort } = selection;
  return samePicker(board.picker, selection.picker) &&
    target.workspace === board.workspacePath && target.session_id === board.activeSessionId &&
    target.agent === board.agent && target.model === board.modelId && mode === board.mode &&
    previous === board.reasoningEffort && previous !== effort &&
    selection.sessionCreatedAt === (board.activeSession?.created_at ?? null) && selection.baseModel === baseModel(board) &&
    selection.provider === uniqueModel(board.models, target.model)?.provider && !effortDisabledReason(board) &&
    board.reasoningVariants.some((variant) => variant.id === (effort ?? 'default'));
}

/** Late snapshots must never replace newer turns, approvals, cancellation
 * state or background activity. Accept only this selection's settings. */
export function applyEffortSelection(
  board: WorkbenchState,
  selection: EffortSelection,
  snapshot: WorkspaceSnapshot,
): WorkbenchState {
  const { target, mode, effort } = selection;
  // Build can display a fallback while the chat still names an unavailable
  // model. An effort change must not silently overwrite that saved id.
  const base = target.agent === 'build' ? target.model : selection.baseModel;
  if (!ownsEffortSelection(board, selection) || !matchesReply(snapshot, target, mode, selection.picker) ||
      (snapshot.session?.created_at ?? null) !== selection.sessionCreatedAt || !consistentSessionRow(snapshot) ||
      (snapshot.session && snapshot.session.model_id !== selection.baseModel) ||
      (snapshot.base_model_id !== undefined && snapshot.base_model_id !== base) ||
      effortProvider(snapshot.models, target.model, snapshot.reasoning_variants) !== selection.provider ||
      snapshot.model_id !== target.model || (snapshot.agent ?? 'build') !== target.agent ||
      snapshot.reasoning_effort !== effort ||
      !snapshot.reasoning_variants.some((variant) => variant.id === (effort ?? 'default'))) {
    return board;
  }
  const variants = snapshot.reasoning_variants;
  const changed = variants.length !== board.reasoningVariants.length ||
    variants.some((variant, index) => variant.id !== board.reasoningVariants[index].id);
  return {
    ...board,
    picker: snapshot.picker,
    reasoningEffort: snapshot.reasoning_effort,
    reasoningVariants: variants,
    models: changed ? board.models.map((row) => row.id === target.model
      ? { ...row, reasoning_variants: variants } : row) : board.models,
    warnings: snapshot.warnings,
  };
}
