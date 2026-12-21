import type { ClosedChatOwner } from '../contract';
import type { SectionDirection } from './tabSectionHistory';
import type { OpenTab } from './tabs';

export const ARCHIVE_TOAST_MS = 8_000;
const MAX_BATCH = 50;
const DEPTH = 10;
const AGE_MS = 300_000;

/** The window's project is separate from each chat's project in Home. */
export interface ArchiveBatch {
  workspace: string;
  owners: ClosedChatOwner[];
  at: number;
  sectionToken: number;
  captured: OpenTab[];
  closed: { tab: OpenTab; index: number; before?: string; after?: string }[];
}

/** Session metadata only, for this window's current workspace. Keep each
 * owner list immutable so old toast callbacks cannot affect a newly added chat. */
export class ArchiveHistory {
  private undo: ArchiveBatch[] = [];
  private redo: ArchiveBatch[] = [];
  private sectionToken = 0;

  // TabSectionHistory issues monotonically increasing tokens on both edits
  // and replays. Keep that ordering even when both events share a millisecond.
  section(token: number | undefined) {
    if (token) this.sectionToken = Math.max(this.sectionToken, token);
  }

  clear() {
    this.undo = [];
    this.redo = [];
  }

  latest(direction: SectionDirection, now = Date.now()) {
    const stack = this[direction];
    while (stack.length && now - stack.at(-1)!.at > AGE_MS) stack.pop();
    return stack.at(-1);
  }

  /** A manual restore, re-archive or failed save invalidates the entire
   * original group. Never silently replay just part of what the user saw. */
  forget(id: string) {
    const keep = (batch: ArchiveBatch) => !batch.owners.some((owner) => owner.id === id);
    this.undo = this.undo.filter(keep);
    this.redo = this.redo.filter(keep);
  }

  record(
    workspace: string, owner: ClosedChatOwner, open?: ArchiveBatch, now = Date.now(), tabs: OpenTab[] = [],
  ) {
    this.forget(owner.id);
    this.redo = [];
    const extend = open && open === this.latest('undo', now) && open.workspace === workspace &&
      open.sectionToken === this.sectionToken && open.owners.length < MAX_BATCH &&
      now >= open.at && now - open.at < ARCHIVE_TOAST_MS;
    if (extend) this.undo.pop();
    const batch = {
      workspace, owners: extend ? [...open.owners, owner] : [owner],
      at: now, sectionToken: this.sectionToken,
      captured: [...(extend ? open.captured : []), ...tabs.filter((tab) => tab.sessionId === owner.id)],
      closed: extend ? [...open.closed] : [],
    };
    this.undo.push(batch);
    if (this.undo.length > DEPTH) this.undo.shift();
    return batch;
  }

  /** Only T73's automatic close qualifies. A user closing a tab manually,
   * a child tab or a later view of the same session is never captured. */
  autoClosed(tabs: OpenTab[], removed: OpenTab[]) {
    for (const tab of removed) {
      const batch = this.undo.find((entry) => entry.captured.some((view) =>
        view.id === tab.id && view.sessionId === tab.sessionId && view.lastUsedAt === tab.lastUsedAt));
      if (!batch || batch.closed.some((item) => item.tab.id === tab.id)) continue;
      const index = tabs.indexOf(tab);
      if (index >= 0) batch.closed.push({
        tab, index, before: tabs[index - 1]?.id, after: tabs[index + 1]?.id,
      });
    }
  }

  finish(
    batch: ArchiveBatch, direction: SectionDirection, committed: boolean, now = Date.now(), tabs: OpenTab[] = [],
  ) {
    const current = this.latest(direction, now) === batch;
    this[direction] = this[direction].filter((entry) => entry !== batch);
    if (!current || !committed) return;
    const next: ArchiveBatch = {
      ...batch, at: now, sectionToken: this.sectionToken, closed: [],
      captured: direction === 'undo' ? [] : tabs.filter((tab) =>
        batch.owners.some((owner) => owner.id === tab.sessionId)),
    };
    this[direction === 'undo' ? 'redo' : 'undo'].push(next);
    return next;
  }
}

/** Reverse the actual removal order, anchoring each insertion to a surviving
 * neighbour. Never change the order or focus of the remaining strip. */
export function restoredArchiveTabs(current: OpenTab[], batch: ArchiveBatch): OpenTab[] | undefined {
  const tabs = [...current];
  for (const { tab, index, before, after } of [...batch.closed].reverse()) {
    const existing = tabs.find((view) => view.id === tab.id);
    if (existing && existing.sessionId !== tab.sessionId) return;
    if (existing) continue;
    const left = tabs.findIndex((view) => view.id === before);
    const right = tabs.findIndex((view) => view.id === after);
    tabs.splice(right >= 0 ? right : left >= 0 ? left + 1 : index, 0, tab);
  }
  return tabs.length === current.length ? current : tabs;
}
