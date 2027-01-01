import type { QueueTarget } from '../contract';

/** Bucket key for the composer shown before any session exists. */
export const NEW_THREAD_QUEUE_KEY = 'new';

/** Bucket key for a session (`null` / blank → the new-thread bucket). */
export function queueStorageKey(sessionId: string | null | undefined): string {
  const id = typeof sessionId === 'string' ? sessionId.trim() : '';
  return id.length > 0 ? `session:${id}` : NEW_THREAD_QUEUE_KEY;
}

// An id can survive a move and a path can host a different chat. Keep the
// exact workspace string returned by the host, including Windows separators.
export function cleanTarget(raw: unknown, bucket: string): QueueTarget | undefined {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw) || !('workspace' in raw) ||
      !('kind' in raw) || typeof raw.workspace !== 'string' || !raw.workspace.trim() ||
      raw.workspace.includes('\0') || raw.workspace.length > 32_768) return;
  const workspace = raw.workspace;
  if (raw.kind === 'draft' && bucket === NEW_THREAD_QUEUE_KEY && Object.keys(raw).length === 2) {
    return { kind: 'draft', workspace };
  }
  if (raw.kind === 'chat' && Object.keys(raw).length === 4 && 'sessionId' in raw &&
      'createdAt' in raw && typeof raw.sessionId === 'string' &&
      raw.sessionId.length > 0 && raw.sessionId.length <= 128 && raw.sessionId.trim() === raw.sessionId &&
      !raw.sessionId.includes('\0') && bucket === queueStorageKey(raw.sessionId) &&
      typeof raw.createdAt === 'number' && Number.isSafeInteger(raw.createdAt) && raw.createdAt >= 0) {
    return { kind: 'chat', workspace, sessionId: raw.sessionId, createdAt: raw.createdAt };
  }
  return;
}

export function queueTarget(
  workspace: string,
  sessionId: string | null,
  createdAt?: number,
): QueueTarget | undefined {
  return cleanTarget(sessionId === null
    ? { kind: 'draft', workspace }
    : { kind: 'chat', workspace, sessionId, createdAt }, queueStorageKey(sessionId));
}

export function sameQueueTarget(a: QueueTarget | undefined, b: QueueTarget | undefined): boolean {
  return !!a && !!b && a.workspace === b.workspace && (a.kind === 'draft'
    ? b.kind === 'draft'
    : b.kind === 'chat' && a.sessionId === b.sessionId && a.createdAt === b.createdAt);
}
