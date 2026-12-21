import type { AsideTarget, GoalAction, GoalContext, GoalPreview, GoalTarget, GoalView } from '../contract';
import { asideTarget, sameAsideTarget } from './sideQuestion';
import type { WorkbenchState } from './workbench';
import { isPrivateCommand } from './secretCommands';

export interface GoalSession {
  target: GoalTarget;
  generation: number;
  tab: string | null;
  anchor: HTMLElement | null;
  command?: string;
  intent: 'status' | 'set' | 'pause' | 'resume' | 'clear';
  objective: string;
}

export function goalTarget(board: WorkbenchState): GoalTarget | null {
  if (board.activeSessionId !== null || board.activeSession) return asideTarget(board);
  const matches = board.models.filter((model) => model.id === board.modelId);
  if (!board.workspacePath || !board.agent || !board.modelId || matches.length !== 1 || !matches[0]?.provider) return null;
  return {
    chat: { session_id: null, workspace: board.workspacePath, agent: board.agent, model: board.modelId },
    base_model: board.draftModelId ?? board.modelId, provider: matches[0].provider,
    mode: board.mode, effort: board.reasoningEffort ?? 'default',
  };
}

export function sameGoalTarget(a: GoalTarget, b: GoalTarget | null) {
  if (!b) return false;
  if (!('effort' in a)) return !('effort' in b) && sameAsideTarget(a, b);
  return 'effort' in b && a.effort === b.effort && a.mode === b.mode &&
    a.chat.agent === b.chat.agent && a.chat.model === b.chat.model && a.chat.workspace === b.chat.workspace &&
    a.base_model === b.base_model && a.provider === b.provider;
}

export function goalIntent(input = ''): Pick<GoalSession, 'intent' | 'objective'> {
  const word = input.trim().toLowerCase();
  if (!word || word === 'status') return { intent: 'status', objective: '' };
  if (word === 'pause' || word === 'resume' || word === 'clear') return { intent: word, objective: '' };
  return { intent: 'set', objective: input };
}

export const goalContext: GoalContext = Object.freeze({ access: 'ask', fast: false, attachment_count: 0 });

const hidden = /[\u0000-\u0008\u000b-\u001f\u007f-\u009f\u061c\u200b-\u200f\u2028-\u202e\u2060-\u206f\ufeff\ud800-\udfff]/u;
const uuid = (id: unknown) => typeof id === 'string' &&
  /^[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}$/i.test(id) &&
  id !== '00000000-0000-0000-0000-000000000000';
const count = (value: number) => Number.isSafeInteger(value) && value >= 0 && value <= 0xffffffff;

export function goalError(value: string) {
  if (value.length > 8000 || [...value].length > 4000) return 'Use at most 4,000 characters.';
  if (hidden.test(value)) return 'Remove hidden control characters from the goal.';
  if (isPrivateCommand(value)) return 'Enter an objective without a local slash command.';
  return null;
}

export function validGoalView(view: GoalView, target: AsideTarget): boolean {
  if (!view || view.session_id !== target.chat.session_id || view.created_at !== target.created_at ||
      view.workspace !== target.chat.workspace || (view.active_turn !== null && !uuid(view.active_turn))) return false;
  const goal = view.goal;
  if (goal === null) return view.active_turn === null;
  return !!goal && typeof goal.objective === 'string' && !!goal.objective.trim() && !goalError(goal.objective) &&
    typeof goal.reason === 'string' && goal.reason.length <= 2048 && !hidden.test(goal.reason) &&
    typeof goal.complete === 'boolean' && count(goal.rounds) && count(goal.stalls) && uuid(goal.revision);
}

export function goalLabel(view: GoalView) {
  return view.goal?.complete ? 'Complete' : view.active_turn ? 'Running' : 'Paused';
}

export function validGoalReview(
  review: GoalPreview, target: AsideTarget, status: GoalView, action: GoalAction,
) {
  const kind = action.kind === 'set' ? (status.goal ? 'replace' : 'start') : action.kind;
  const objective = action.kind === 'set' ? action.objective : status.goal?.objective;
  return !!review && !status.active_turn && validGoalView(status, target) &&
    review.session_id === target.chat.session_id && review.provider === target.provider &&
    review.model === target.chat.model && kind === review.action && uuid(review.review_id) &&
    !(kind === 'resume' && status.goal?.complete) && !!objective?.trim() &&
    !goalError(objective) && objective === review.objective &&
    [review.input_cost_per_mtok, review.output_cost_per_mtok].every((n) => Number.isFinite(n) && n >= 0) &&
    (kind === 'clear' ? review.max_checks === 0 :
      Number.isInteger(review.max_checks) && review.max_checks >= 1 && review.max_checks <= 50);
}

// A draft review is the only point at which the host may supply a new
// identity. Every other field stays bound to the visible draft choices.
export function goalApprovalTarget(
  preview: GoalPreview, target: GoalTarget, status: GoalView | null | undefined, action: GoalAction,
): AsideTarget | null {
  if (!('effort' in target)) {
    return status && preview?.created_at === undefined && validGoalReview(preview, target, status, action) ? target : null;
  }
  const created = preview?.created_at;
  if (status !== undefined || action.kind !== 'set' || !uuid(preview?.session_id) ||
      created === undefined || !Number.isSafeInteger(created) || created <= 0) return null;
  const reserved = {
    chat: { ...target.chat, session_id: preview.session_id }, created_at: created,
    base_model: target.base_model, provider: target.provider, mode: target.mode,
  };
  const empty = {
    session_id: preview.session_id, created_at: created, workspace: target.chat.workspace,
    active_turn: null, goal: null,
  };
  return validGoalReview(preview, reserved, empty, action) ? reserved : null;
}

// Provider and bridge failures can contain prompt fragments. Only show
// fixed public messages from the host.
const notices = new Set([
  'The chat or its settings changed. Review the goal again.',
  'Finish the current job or decision before changing this goal.',
  'Goals require Ask access, standard speed and a text-only prompt.',
  'This session does not allow interactive goal checks.',
  'The goal contains protected values or unsafe characters.',
  'Use an objective between 1 and 4,000 characters.',
]);

export function goalFailure(error: unknown, submitted = false) {
  if (typeof error === 'string' && notices.has(error)) return error;
  return submitted
    ? 'Couldn’t verify the change. Check the goal and chat before trying again.'
    : 'Couldn’t review this goal. Check your permissions, model and text for protected values.';
}
