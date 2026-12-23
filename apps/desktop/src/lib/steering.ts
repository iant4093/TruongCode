import type { SessionDetail, SteerOwner, SteerPromptResult, SteerTurn, WorkspaceSnapshot } from '../contract';
import { displayedQueueTarget } from './followups';
import type { WorkbenchState } from './workbench';

export interface ActiveSteer {
  kind: 'active';
  turn: SteerTurn;
  model: string;
  agent: string;
  mode: WorkbenchState['mode'];
}

/** Undefined is reserved for legacy hosts. A null slot never authorizes a steer.
 * Each admission or recovery has a unique lifetime, even within one chat. */
export type Steering = ActiveSteer | { kind: 'sending' | 'recover' } | null;

export function steerOwner(board: WorkbenchState): SteerOwner | null {
  if (!board.busy || board.cancelling || !board.modelId || !board.agent) return null;
  const row = displayedQueueTarget(board);
  if (row?.kind !== 'chat' || !board.runningSessionIds.includes(row.sessionId)) return null;
  return { workspace_path: row.workspace, session_id: row.sessionId, created_at: row.createdAt };
}

function sameOwner(a: SteerOwner | null, b: SteerOwner): boolean {
  return !!a && a.session_id === b.session_id && a.workspace_path === b.workspace_path &&
    a.created_at === b.created_at;
}

export function activeSteer(board: WorkbenchState): ActiveSteer | null {
  const slot = board.steering;
  return slot?.kind === 'active' && board.modelId === slot.model && board.agent === slot.agent &&
    board.mode === slot.mode && sameOwner(steerOwner(board), slot.turn) ? slot : null;
}

/** Leaving a chat releases its display slot. A new slot can present the
 * same outstanding receipt only after revalidating the entire route. */
export function sameSteerTurn(active: ActiveSteer | null, target: ActiveSteer): boolean {
  return !!active && sameOwner(active.turn, target.turn) && active.turn.turn_id === target.turn.turn_id &&
    active.model === target.model && active.mode === target.mode && active.agent === target.agent;
}

function validId(id: unknown): id is string {
  return typeof id === 'string' && /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(id) &&
    id !== '00000000-0000-0000-0000-000000000000';
}

export function acceptedSteer(result: SteerPromptResult, target: ActiveSteer): boolean {
  return result?.session_id === target.turn.session_id && validId(result.message_id);
}

function bind(board: WorkbenchState, id: unknown): Steering {
  const owner = steerOwner(board);
  if (!owner || !validId(id)) return null;
  return { kind: 'active', turn: { ...owner, turn_id: id }, model: board.modelId, agent: board.agent, mode: board.mode };
}

export function resolveSteer(board: WorkbenchState, slot: Steering, owner: SteerOwner, id: unknown): WorkbenchState {
  if (!slot || slot.kind === 'active' || board.steering !== slot || !sameOwner(steerOwner(board), owner)) return board;
  return { ...board, steering: bind(board, id) };
}

export function hydrateSteer(
  board: WorkbenchState, source: WorkspaceSnapshot | SessionDetail, previous?: WorkbenchState,
): WorkbenchState {
  if (!Object.hasOwn(source, 'steer_turn_id')) {
    return previous?.steering === undefined ? board : { ...board, steering: null };
  }
  const slot = source.session?.created_at === board.activeSession?.created_at ? bind(board, source.steer_turn_id) : null;
  const prior = previous && activeSteer(previous);
  if (!prior || slot?.kind !== 'active' || slot.turn.turn_id !== prior.turn.turn_id ||
      !sameOwner(slot.turn, prior.turn) || slot.agent !== prior.agent || slot.mode !== prior.mode ||
      slot.model !== prior.model) return { ...board, steering: slot };

  // Another chat can trigger a refresh before an accepted steer is written.
  // Keep its pending card until the matching persisted message takes over.
  const pending = previous.turns.filter(turn => turn.steerPending);
  if (!pending.length) return { ...board, steering: prior };
  const saved = new Set(board.turns.map(turn => turn.request?.id));
  const missing = pending.filter(turn => !saved.has(turn.request?.id));
  return { ...board, steering: prior, turns: [...board.turns, ...missing] };
}
