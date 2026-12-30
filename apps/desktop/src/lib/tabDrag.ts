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

/** Hit testing and speed are in viewport pixels. A pointer just past the edge
 * may keep scrolling, but only the caller's in-bounds hit can accept a drop. */
export function dragEdge(
  bounds: DOMRectReadOnly, axis: 'x' | 'y', x: number, y: number, first: number, last: number,
) {
  const margin = 48;
  if (x < bounds.left - margin || x > bounds.right + margin ||
      y < bounds.top - margin || y > bounds.bottom + margin) return;
  const start = axis === 'x' ? bounds.left : bounds.top;
  const end = axis === 'x' ? bounds.right : bounds.bottom;
  const point = axis === 'x' ? x : y;
  const size = end - start;
  if (!(size > 0)) return;
  const band = Math.min(size / 2, 44, Math.max(24, size * 0.12));
  const speed = (distance: number) => 540 * Math.min(1.5, 1 - distance / band);
  if (point < start + band && first < start) return { rate: -speed(point - start), room: start - first };
  if (point > end - band && last > end) return { rate: speed(end - point), room: last - end };
}

/** One animation frame per gesture, independent of pointer event frequency.
 * Recheck the owner and lane in paint before every write, including a held
 * pointer. Preserve fractions when the WebView rounds its scroll offset. */
export function dragScroll(
  node: HTMLElement, offset: 'scrollLeft' | 'scrollTop', paint: (time: number) => void,
) {
  let frame: number | undefined, last: number | undefined;
  let carry = 0;
  function stop() {
    if (frame !== undefined) window.cancelAnimationFrame(frame);
    frame = last = undefined;
    carry = 0;
  }
  function update(edge: ReturnType<typeof dragEdge>, now?: number) {
    if (!edge) return stop();
    if (now !== undefined) {
      const seconds = last === undefined ? 1 / 120 : Math.min(50, Math.max(0, now - last)) / 1000;
      last = now;
      const zoom = node.currentCSSZoom || (node.offsetWidth && node.getBoundingClientRect().width / node.offsetWidth) || 1;
      const distance = Math.sign(edge.rate) * Math.min(edge.room, Math.abs(edge.rate) * seconds);
      const before = node[offset];
      const wanted = before + distance / zoom + carry;
      node[offset] = wanted;
      carry = wanted - node[offset];
      if (before === node[offset] && Math.abs(carry) >= 1) return stop();
    }
    if (frame === undefined) {
      const id = window.requestAnimationFrame(time => {
        if (frame !== id) return;
        frame = undefined;
        paint(time);
      });
      frame = id;
    }
  }
  return { update, stop };
}
