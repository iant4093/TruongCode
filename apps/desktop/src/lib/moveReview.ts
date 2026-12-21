import type { HomeSession, PermissionRequest, SessionDto } from '../contract';

const uuid = /^[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/;
const hidden = /[\x00-\x09\x0b-\x1f\x7f-\x9f\u061c\u200b\u200e\u200f\u2028-\u202e\u2066-\u2069\ufeff]/;
const disclosure = 'Messages and models stay with these chats. The move clears saved goals. Their old undo, redo, working directories, effort overrides, worker names and completed shell logs will be cleared. No files will move. Your open chat stays here.';

function checkout(lines: string[], name: string): boolean {
  return /^[a-zA-Z0-9][a-zA-Z0-9._-]{0,63}$/.test(name) &&
    !name.includes('..') && !/(?:\.|\.lock)$/i.test(name) &&
    /^Repository (?:[A-Za-z]:)?\//.test(lines[0]) &&
    lines[1] === 'Branch truongcode/' + name &&
    /^Destination (?:[A-Za-z]:)?\//.test(lines[2]) && lines[2].endsWith('/' + name) &&
    /^Commit [0-9a-f]{40}(?:[0-9a-f]{24})?$/.test(lines[3]);
}

// Validate the complete host disclosure on display and again on submission.
// Never reconstruct missing details from the target or from a cached chat.
export function completeRemoval(target: string, description: string): boolean {
  const name = target.replaceAll('\\', '/').slice('session://worktree_remove/'.length);
  if (hidden.test(description)) return false;
  const lines = description.split('\n');
  return lines.length === 7 &&
    /^Workspace (?:[A-Za-z]:)?\//.test(lines[0]) &&
    lines[1] === 'Remove managed worktree ' + name &&
    checkout(lines.slice(2, 6), name) &&
    lines[6] === 'Only this clean checkout will be removed. The branch and commits will be kept. This cannot be undone.';
}

export interface MoveReview {
  workspace: string;
  ids: string[];
}

export function readMoveReview(request: PermissionRequest): MoveReview | null {
  const { description, session_id: origin } = request;
  const target = request.target.replaceAll('\\', '/').split('/');
  if (request.action !== 'subagent' || target.length !== 5 || target[0] !== 'session:' ||
      target[1] || target[2] !== 'move' || !uuid.test(origin) ||
      typeof description !== 'string' || hidden.test(description)) return null;
  const [, , , id, name] = target;
  const lines = description.split('\n');
  const count = lines.length - 12;
  if (count < 0 || count > 16 || !uuid.test(id) || id === origin ||
      !/^Workspace (?:[A-Za-z]:)?\//.test(lines[0]) || lines[1] !== 'Move chat ' + id ||
      !/^Title \S/.test(lines[2]) || lines[3] !== 'Requested by ' + origin ||
      lines[4] !== 'Worktree ' + name || !checkout(lines.slice(5, 9), name) ||
      lines[9] !== 'Child chats ' + count ||
      !/^Undo snapshots (?:0|[1-9]\d*)$/.test(lines[10 + count]) ||
      lines[11 + count] !== disclosure) return null;
  const ids = [id];
  for (const line of lines.slice(10, 10 + count)) {
    const child = /^Child (\S+) · \S/.exec(line)?.[1];
    if (!child || !uuid.test(child) || child === origin || ids.includes(child)) return null;
    ids.push(child);
  }
  return { workspace: lines[0].slice('Workspace '.length), ids };
}

/** A move refreshes the project lists without adopting any host transcript.
 * Only drop the old family after the host reports a newer, different home.
 * A missing row in a bounded overview never implies that it left. */
export function movedFamily(
  sessions: readonly SessionDto[],
  home: readonly HomeSession[],
  workspace: string,
  moved: ReadonlySet<string>,
  protectedIds: ReadonlySet<string>,
): Set<string> {
  const departed = new Set<string>();
  const children = new Map<string, string[]>();
  const roots = new Map<string, SessionDto>();
  for (const session of sessions) {
    if (session.parent_id === null) {
      roots.set(session.id, session);
      continue;
    }
    const group = children.get(session.parent_id) ?? [];
    group.push(session.id);
    children.set(session.parent_id, group);
  }
  for (const entry of home) {
    const saved = roots.get(entry.id);
    if (!saved || !moved.has(entry.id) || !entry.workspace_path || entry.workspace_path === workspace ||
        entry.updated_at < saved.updated_at) continue;
    const ids = new Set([entry.id]);
    for (const parent of ids) {
      for (const child of children.get(parent) ?? []) ids.add(child);
    }
    if (![...ids].some((id) => protectedIds.has(id))) {
      for (const id of ids) departed.add(id);
    }
  }
  return departed;
}
