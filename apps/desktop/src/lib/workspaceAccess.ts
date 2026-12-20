import type { PermissionRequest, SessionDto } from '../contract';
import { permissionRootFor } from './accessMode';

/** An open-workspace choice lives only in the workbench's React state. */
export interface WorkspaceAccess {
  readonly workspace: string;
  readonly enabled: boolean;
}

export interface WorkspaceAccessTarget {
  readonly workspace: string;
  readonly owner: number;
  readonly revision: number;
  readonly current: boolean | null;
  readonly global: boolean;
}

export function workspaceAccessLabel(current: boolean | null, global: boolean): string {
  if (current === null) return global ? 'Use global (Accept all)' : 'Use global (Ask)';
  return current ? 'Accept all' : 'Ask';
}

/** Desktop snapshots supply a canonical absolute path with forward slashes.
 * Fail closed on ambiguous or visually misleading confirmation text. Never
 * normalize a different path or look up remembered trust by a display name. */
export function validAccessWorkspace(path: string): boolean {
  if (typeof path !== 'string' || !path || path.trim() !== path ||
      /[\\\u0000-\u001f\u007f-\u009f\u200b-\u200f\u2028-\u202e\u2066-\u2069\ufeff]/u.test(path)) return false;
  const prefix = path.match(/^(?:[A-Za-z]:\/|\/\/|\/)/)?.[0];
  if (!prefix) return false;
  const rest = path.slice(prefix.length);
  if (!rest) return prefix !== '//';
  const parts = rest.split('/');
  return (prefix !== '//' || parts.length >= 2) &&
    parts.every((part) => !!part && part !== '.' && part !== '..' && part.trim() === part);
}

export function workspaceFallback(
  choice: WorkspaceAccess | null,
  workspace: string,
  global: boolean,
): boolean {
  if (!choice) return global;
  return choice.enabled && workspace === choice.workspace && validAccessWorkspace(workspace);
}

type Owner = Pick<SessionDto, 'id' | 'parent_id'>;
interface Source {
  workspacePath: string;
  sessions: readonly Owner[];
  activeSession: Owner | null;
}
interface Hidden {
  sessionId: string;
  workspacePath: string;
  board: Source;
}

/** Resolve every ancestor within a single workspace. Never join a child on
 * the visible board to an apparent parent in another running chat's cache.
 * A different workspace claiming even an intermediate id is ambiguous. */
export function permissionSessionOwner(
  board: Source,
  hidden: ReadonlyMap<string, Hidden>,
  running: readonly string[],
  sessionId: string,
  displayedId: string | null,
): { workspace: string; root: string } | null {
  const boards = [board];
  for (const id of running) {
    const cache = hidden.get(id);
    if (!cache) continue;
    if (cache.sessionId !== id || cache.workspacePath !== cache.board.workspacePath ||
        cache.board.activeSession?.id !== id) return null;
    boards.push(cache.board);
  }
  const owners = new Map<string, string>();
  const ambiguous = new Set<string>();
  const sources = boards.map((source) => {
    const rows = source.activeSession ? [...source.sessions, source.activeSession] : source.sessions;
    for (const row of rows) {
      if (owners.has(row.id) && owners.get(row.id) !== source.workspacePath) ambiguous.add(row.id);
      owners.set(row.id, source.workspacePath);
    }
    return { rows, workspace: source.workspacePath };
  });
  const workspace = owners.get(sessionId);
  if (!workspace || !validAccessWorkspace(workspace)) return null;
  const sessions = sources.filter((source) => source.workspace === workspace)
    .flatMap((source) => source.rows.filter((row) => !ambiguous.has(row.id)));
  const root = permissionRootFor(sessions, sessionId, workspace === board.workspacePath ? displayedId : null, running);
  return root ? { root, workspace } : null;
}

/**
 * Permission events have a session id, not a workspace path. A live id alone
 * is insufficient because the window also serves running chats in other
 * workspaces. Rebuild the chain within one verified workspace. Conflicting
 * claims, incomplete parents, idle requests and stale caches must ask.
 * Caller handles explicit chat choices and mandatory consent separately.
 */
export function workspaceRequestFallback(
  choice: WorkspaceAccess,
  board: Source,
  hidden: ReadonlyMap<string, Hidden>,
  running: readonly string[],
  request: Pick<PermissionRequest, 'id' | 'session_id' | 'target'>,
  root: string,
  global: boolean,
): boolean {
  if (choice.workspace !== board.workspacePath || !validAccessWorkspace(board.workspacePath) ||
      !request.id?.trim() || !request.target?.trim() || !request.session_id?.trim() || !root) return false;
  const owner = permissionSessionOwner(board, hidden, running, request.session_id, null);
  if (!owner || owner.root !== root) return false;
  return owner.workspace === choice.workspace ? choice.enabled : global;
}
