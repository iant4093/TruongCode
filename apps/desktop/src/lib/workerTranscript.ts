import type { WorkbenchState } from './workbench';

type SessionSelection = Pick<WorkbenchState, 'activeSessionId' | 'activeSession' | 'sessions'>;

/** Only persisted parentage identifies a worker. Explore mode, a running
 * worker elsewhere, and optimistic first sends do not change the composer.
 * Explicit IDs are for background follow-up drains. */
export function workerParentId(
  board: SessionSelection,
  sessionId: string | null = board.activeSessionId,
): string | null {
  if (sessionId === null) return null;
  const session = board.activeSession?.id === sessionId
    ? board.activeSession
    : board.sessions.find((item) => item.id === sessionId);
  return session?.parent_id ?? null;
}
