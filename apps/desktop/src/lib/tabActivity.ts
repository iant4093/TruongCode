import { closedOwner, type ClosedOwner } from './closedTabHistory';
import type { InboxWaitingKind, InboxWaitingSource } from './inbox';
import type { SessionUiState } from './sessionState';
import type { OpenTab } from './tabs';

type Scope = Parameters<typeof closedOwner>[0] & {
  preferences: { openTabs: readonly OpenTab[] };
  pendingDelete: { hiddenIds: readonly string[] } | null;
  sessionUi: Pick<SessionUiState, 'archived' | 'hidden' | 'unread'> &
    Partial<Pick<SessionUiState, 'pinned' | 'pinFolders'>>;
};
type Root = { root: string; workspace: string };

export type TabFailure = ClosedOwner & { sessionId: string };

function visibleOwner(s: Scope, id: string) {
  if (s.pendingDelete?.hiddenIds.includes(id) || s.sessionUi.archived.includes(id) ||
      s.sessionUi.hidden.includes(id)) return;
  if (s.preferences.openTabs.some((tab) => tab.sessionId === id)) return closedOwner(s, id);
  // A grouped pin remains visible when its last tab is closed. Home alone
  // cannot establish a closed pin's owner in the active project.
  if (!s.sessionUi.pinned?.includes(id) || !s.sessionUi.pinFolders?.length) return;
  const owner = closedOwner(s, id);
  if (owner?.workspace === s.board.workspacePath && s.sessionUi.pinFolders.some((folder) =>
    folder.workspace === owner.workspace &&
    folder.members.some((member) => member.id === id && member.createdAt === owner.createdAt))) return owner;
}

/** Window-local only. The ordinary unread flag is persisted separately.
 * An attributed outcome belongs to an exact primary chat, never to a title,
 * to a tab's position, or to a new chat reusing an old identifier. */
export function tabFailure(s: Scope, id: string, origin: Root | null): TabFailure | undefined {
  if (origin?.root !== id) return;
  const owner = visibleOwner(s, id);
  if (owner?.workspace === origin.workspace) return { sessionId: id, ...owner };
}

export function retainTabFailures(
  s: Scope, failures: readonly TabFailure[], started: ReadonlySet<string>,
  settling?: ReadonlySet<TabFailure>,
) {
  const remaining = failures.filter((stamp) => {
    const { sessionId, createdAt, workspace } = stamp;
    if ((started.has(sessionId) && !settling?.has(stamp)) || !s.sessionUi.unread.includes(sessionId)) return false;
    const owner = visibleOwner(s, sessionId);
    return owner?.workspace === workspace && owner.createdAt === createdAt;
  });
  return remaining.length === failures.length ? failures : remaining;
}

export type WaitingOwners = ReadonlyMap<string, TabFailure | null>;

/** Pin the verified owner for the lifetime of each pending request. A moved,
 * replaced or reparented worker cannot light up an unrelated tab. Only the
 * generic request kind reaches the tab, never the request or its text. */
export function waitingTabs(
  s: Scope, sources: readonly (InboxWaitingSource & { key: string })[], running: ReadonlySet<string>,
  origin: (sessionId: string) => Root | null, prior?: WaitingOwners,
) {
  const waiting = new Map<string, InboxWaitingKind>();
  const owners = new Map<string, TabFailure | null>();
  for (const source of sources) {
    const owner = origin(source.sessionId);
    const current = owner && running.has(owner.root) ? tabFailure(s, owner.root, owner) : undefined;
    const first = prior?.get(source.key);
    if (!current || (first !== undefined && (!first || first.sessionId !== current.sessionId ||
        first.createdAt !== current.createdAt || first.workspace !== current.workspace))) {
      owners.set(source.key, null);
      continue;
    }
    owners.set(source.key, current);
    if (waiting.get(current.sessionId) !== 'approval') waiting.set(current.sessionId, source.kind);
  }
  return { waiting, owners };
}
