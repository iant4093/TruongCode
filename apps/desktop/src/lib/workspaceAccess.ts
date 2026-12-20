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
  let scope: string | undefined;
  const sessions: Owner[] = [];
  const include = (source: Source) => {
    const claims = (row: Owner) => row.id === root || row.id === request.session_id;
    if (!source.sessions.some(claims) && !(source.activeSession && claims(source.activeSession))) return true;
    if (!validAccessWorkspace(source.workspacePath) || (scope && scope !== source.workspacePath)) return false;
    scope = source.workspacePath;
    for (const row of source.sessions) sessions.push(row);
    if (source.activeSession) sessions.push(source.activeSession);
    return true;
  };
  if (!include(board)) return false;
  for (const id of running) {
    const cache = hidden.get(id);
    if (!cache) continue;
    if (cache.sessionId !== id || cache.workspacePath !== cache.board.workspacePath ||
        cache.board.activeSession?.id !== id || !include(cache.board)) return false;
  }
  if (!scope || permissionRootFor(sessions, request.session_id, null, running) !== root) return false;
  return scope === choice.workspace ? choice.enabled : global;
}
