import { pinBlocks, samePin, validPinOwner, type PinFolder, type PinMember, type PinOwner } from './pinFolders';
import type { SidebarSessionRow } from './sidebarProjects';

/** Only pins in a deliberately reordered run get a rank. The legacy pinned
 * list continues to drive pinning, the palette, and all other navigation. */
export function readPinOrder(raw: unknown, pinned: readonly string[], limit: number): PinOwner[] {
  if (!Array.isArray(raw) || !pinned.length) return [];
  const pins = new Set(pinned);
  const seen = new Set<string>();
  const result: PinOwner[] = [];
  for (const value of raw.slice(0, limit)) {
    if (!validPinOwner(value) || !pins.has(value.id)) continue;
    const { workspace, id, createdAt } = value;
    const key = workspace + '\0' + id;
    if (seen.has(key)) continue;
    seen.add(key);
    result.push({ workspace, id, createdAt });
  }
  return result;
}

export function samePinOrder(left: readonly PinOwner[] = [], right: readonly PinOwner[] = []) {
  return left === right || (left.length === right.length && left.every((member, i) =>
    member.workspace === right[i]!.workspace && samePin(member, right[i]!)));
}

export interface PinTarget {
  workspace: string;
  folder: string | null;
  siblings: PinMember[];
  index: number;
  custom: boolean;
}

export type PinDestination = number | 'newest';

export interface PinGesture {
  target: PinTarget;
  current: () => boolean;
  commit: (destination: PinDestination) => boolean;
}

export function samePinTarget(target: PinTarget, latest?: PinTarget) {
  return !!latest && target.workspace === latest.workspace && target.folder === latest.folder &&
    target.index === latest.index && target.custom === latest.custom &&
    target.siblings.length === latest.siblings.length &&
    target.siblings.every((member, i) => samePin(member, latest.siblings[i]!));
}

/** Fill only this run's slots. Hidden pins, unmounted projects and other
 * groups retain their identities and relative positions, including on reset. */
export function movePin(
  order: PinOwner[], target: PinTarget, destination: PinDestination,
): PinOwner[] | undefined {
  const { workspace, siblings, index } = target;
  const byId = new Map(siblings.map((member) => [member.id, member]));
  if (byId.size !== siblings.length || siblings.length < 2 || !Number.isInteger(index) || !siblings[index]) return;
  const moved = [...siblings];
  if (destination === 'newest') {
    if (!target.custom) return;
    moved.length = 0;
  } else {
    if (!Number.isInteger(destination) || !siblings[destination] || index === destination) return;
    const [source] = moved.splice(index, 1);
    moved.splice(destination, 0, source!);
  }
  const next: PinOwner[] = [];
  let cursor = 0;
  for (const entry of order) {
    const match = entry.workspace === workspace && byId.get(entry.id);
    if (!match) next.push(entry);
    else {
      if (!samePin(match, entry)) return;
      if (cursor < moved.length) next.push({ ...moved[cursor++]!, workspace });
    }
  }
  while (cursor < moved.length) next.push({ ...moved[cursor++]!, workspace });
  if (!samePinOrder(order, next)) return next;
}

type Family = { member: PinMember; rows: SidebarSessionRow[]; rank: number | undefined };

/** The sidebar groups pins before ordering. A loose pin stops at a folder,
 * workers follow their actual root, and unverified rows always form a boundary.
 * Unranked families keep their normal newest-first slots. */
export function pinLayout(
  rows: readonly SidebarSessionRow[], workspace: string, owners: ReadonlyMap<string, number>,
  folders: readonly PinFolder[], order: readonly PinOwner[],
) {
  const targets = new Map<string, PinTarget>();
  const blocks = pinBlocks(rows, workspace, folders, owners) ?? [{ rows: [...rows], folder: undefined }];
  const ranks = new Map<string, number>();
  const seen = new Set<string>();
  const disputed = new Set<string>();
  for (const row of rows) {
    if (!owners.has(row.session.id)) continue;
    if (row.workspacePath !== workspace || row.isChild || row.session.parent_id !== null ||
        owners.get(row.session.id) !== row.session.created_at || seen.has(row.session.id)) {
      disputed.add(row.session.id);
    }
    seen.add(row.session.id);
  }
  for (const [index, entry] of order.entries()) {
    if (entry.workspace !== workspace) continue;
    if (owners.get(entry.id) !== entry.createdAt || ranks.has(entry.id)) disputed.add(entry.id);
    else ranks.set(entry.id, index);
  }
  for (const block of blocks) {
    const result: SidebarSessionRow[] = [];
    const { folder } = block;
    const complete = !folder || (!folder.collapsed &&
      folder.members.every((member) => !disputed.has(member.id) && owners.get(member.id) === member.createdAt) &&
      block.rows.filter((row) => !row.isChild).length === folder.members.length);
    const run: Family[] = [];
    const emit = () => {
      if (!run.length) return;
      const ranked = run.filter((family) => family.rank !== undefined).sort((a, b) => a.rank! - b.rank!);
      let cursor = 0;
      const placed = run.map((family) => family.rank === undefined ? family : ranked[cursor++]!);
      const siblings = placed.map((family) => family.member);
      for (const [index, family] of placed.entries()) {
        if (complete && run.length > 1) targets.set(family.member.id, {
          workspace, folder: folder?.id ?? null, siblings, index, custom: ranked.length >= 2,
        });
        for (const row of family.rows) result.push(row);
      }
      run.length = 0;
    };
    for (const row of block.rows) {
      const { id, created_at, parent_id } = row.session;
      if (row.workspacePath === workspace && !row.isChild && parent_id === null &&
          row.rootId === id && !disputed.has(id) && owners.get(id) === created_at) {
        run.push({ member: { id, createdAt: created_at }, rows: [row], rank: ranks.get(id) });
      } else if (row.workspacePath === workspace && row.isChild && row.rootId && row.rootId === run.at(-1)?.member.id) {
        run.at(-1)!.rows.push(row);
      } else {
        emit();
        result.push(row);
      }
    }
    emit();
    block.rows = result;
  }
  return { blocks, targets };
}
