import { sectionFor, type SectionTarget, type TabSection, type TabSelection } from './tabSections';
import type { OpenTab } from './tabs';

export interface TabMove {
  /** A contiguous run of ordinary tabs in one workspace, in display order. */
  lane: string[];
  /** View IDs, in display order even when chats were picked in reverse. */
  moving: string[];
}

export interface TabDrop {
  id: string;
  side: 'before' | 'after';
}

export interface TabGesture {
  move: TabMove;
  current: () => boolean;
  commit: (drop: TabDrop) => void;
}

export type PrepareTabMove = (tabId: string) => TabGesture | null;

/**
 * sectionOwners excludes unknown, pinned, removed and child chats. Named
 * sections own their own sort order (including folded members). All are hard
 * boundaries, as is the beginning of another project's tabs.
 */
export function planTabMove(
  tabs: readonly OpenTab[], owners: ReadonlyMap<string, SectionTarget>,
  sections: readonly TabSection[], selection: TabSelection | null, id: string,
): TabMove | null {
  const index = tabs.findIndex((tab) => tab.id === id);
  const source = tabs[index];
  if (!source || new Set(tabs.map((tab) => tab.id)).size !== tabs.length) return null;
  const owner = owners.get(source.sessionId);
  if (!owner) return null;
  const workspace = owner.workspace;
  function eligible(tab: OpenTab) {
    const target = owners.get(tab.sessionId);
    return !!target && target.workspace === workspace && !sectionFor(sections, target);
  }
  if (!eligible(source)) return null;
  let start = index, end = index + 1;
  while (start > 0 && eligible(tabs[start - 1]!)) start--;
  while (end < tabs.length && eligible(tabs[end]!)) end++;
  const lane = tabs.slice(start, end).map((tab) => tab.id);
  if (lane.length < 2) return null;

  let moving = [id];
  // Picking chats highlights all views of each selected chat. A normal
  // (unselected) drag always targets exactly the grabbed view.
  if (selection?.surface === 'tabs' && selection.ids.includes(source.sessionId)) {
    if (selection.workspace !== workspace) return null;
    const picked = tabs.filter((tab) => selection.ids.includes(tab.sessionId));
    if (picked.some((tab) => !lane.includes(tab.id)) ||
        selection.ids.some((sessionId) => !picked.some((tab) => tab.sessionId === sessionId))) return null;
    moving = picked.map((tab) => tab.id);
  }
  return moving.length < lane.length ? { lane, moving } : null;
}

/** Shift the entire selection over one neighbor, keeping other views in order. */
export function adjacentTabDrop({ lane, moving }: TabMove, delta: -1 | 1): TabDrop | null {
  const edge = delta < 0 ? moving[0]! : moving[moving.length - 1]!;
  const remaining = lane.filter((id) => !moving.includes(id));
  // For a disjoint selection already touching an edge, gather it at
  // that edge. This also covers picking the first and last tabs.
  const id = lane[lane.indexOf(edge) + delta] ??
    (delta < 0 ? remaining[0] : remaining[remaining.length - 1]);
  if (!id) return null;
  const drop: TabDrop = { id, side: delta < 0 ? 'before' : 'after' };
  return movedTabIds({ lane, moving }, drop) ? drop : null;
}

export function movedTabIds({ lane, moving }: TabMove, drop: TabDrop): string[] | null {
  if (!lane.includes(drop.id) || moving.includes(drop.id)) return null;
  const stationary = lane.filter((id) => !moving.includes(id));
  stationary.splice(stationary.indexOf(drop.id) + (drop.side === 'after' ? 1 : 0), 0, ...moving);
  return stationary.some((id, i) => lane[i] !== id) ? stationary : null;
}

/** Reuse records so active identity, busy state, recency and duplicate
 * session views survive the move. A stale or redundant move is a no-op. */
export function applyTabMove(tabs: OpenTab[], move: TabMove, drop: TabDrop): OpenTab[] {
  const order = movedTabIds(move, drop);
  const start = tabs.findIndex((tab) => tab.id === move.lane[0]);
  if (!order || start < 0 || move.lane.some((id, i) => tabs[start + i]?.id !== id)) return tabs;
  const byId = new Map(tabs.map((tab) => [tab.id, tab]));
  const result = tabs.slice();
  result.splice(start, move.lane.length, ...order.map((id) => byId.get(id)!));
  return result;
}
