import type { InboxWaitingKind } from './inbox';
import type { PinFolder } from './pinFolders';
import type { SidebarSessionRow } from './sidebarProjects';
import type { TabFailure } from './tabActivity';

export type PinMark = InboxWaitingKind | 'failed' | 'unread';
const priority = { approval: 4, question: 3, failed: 2, unread: 1 };

interface Signals {
  owners: ReadonlyMap<string, number>;
  active: string | null;
  running: ReadonlySet<string>;
  stopping: ReadonlySet<string>;
  muted: readonly string[];
  unread: readonly string[];
  waiting?: ReadonlyMap<string, InboxWaitingKind>;
  failures?: readonly TabFailure[];
}

/** One generic signal for a folded group. A worker belongs to its verified
 * root. Muting hides passive results but never a turn awaiting a decision. */
export function pinActivity(folder: PinFolder, rows: readonly SidebarSessionRow[], signals: Signals) {
  const active = rows.find((row) => row.session.id === signals.active)?.rootId ?? signals.active;
  const members = new Map(folder.members.map((item) => [item.id, item.createdAt]));
  let mark: PinMark | undefined;
  let unread = 0;
  for (const row of rows) {
    const { id, parent_id, created_at } = row.session;
    if (row.workspacePath !== folder.workspace || row.isChild || parent_id !== null ||
        members.get(id) !== created_at || signals.owners.get(id) !== created_at) continue;
    members.delete(id);
    const passive = !signals.muted.includes(id) && signals.unread.includes(id);
    if (!folder.collapsed) {
      if (passive) unread++;
      continue;
    }
    if (id === active || signals.stopping.has(id)) continue;
    let candidate: PinMark | undefined;
    if (signals.running.has(id)) {
      candidate = signals.waiting?.get(id);
    } else if (passive) {
      unread++;
      const failure = signals.failures?.some((entry) => entry.workspace === folder.workspace &&
        entry.sessionId === id && entry.createdAt === created_at);
      candidate = failure ? 'failed' : 'unread';
    }
    if (candidate && (!mark || priority[candidate] > priority[mark])) mark = candidate;
  }
  return { mark, unread };
}
