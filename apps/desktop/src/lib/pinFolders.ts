import { normalizeProjectPath } from './projects';
import type { SidebarSessionRow } from './sidebarProjects';

export const PIN_COLORS = ['blue', 'green', 'amber', 'rose'] as const;
export type PinColor = (typeof PIN_COLORS)[number];

function pinColor(value: unknown) {
  return PIN_COLORS.find((color) => value === color);
}

export interface PinMember { id: string; createdAt: number }
export interface PinOwner extends PinMember { workspace: string }
export interface PinFolder {
  id: string;
  workspace: string;
  name: string;
  color?: PinColor;
  collapsed: boolean;
  members: PinMember[];
}

const LIMIT = 100;
const MAX_MEMBERS = 500;
const UNSAFE = /[\u0000-\u001f\u007f-\u009f\u061c\u200e\u200f\u2028-\u202e\u2066-\u2069]/;
const valid = (s: unknown, max: number): s is string =>
  typeof s === 'string' && !!s.trim() && s.length <= max && !UNSAFE.test(s);
export function validPinOwner(value: unknown): value is PinOwner {
  if (!value || typeof value !== 'object') return false;
  const { workspace, id, createdAt } = value as PinOwner;
  return valid(workspace, 4096) && normalizeProjectPath(workspace) === workspace && valid(id, 256) &&
    Number.isSafeInteger(createdAt) && createdAt >= 0;
}

const nameKey = (name: string) => name.trim().normalize('NFC').toLowerCase();

export function folderNameIssue(folders: readonly PinFolder[], workspace: string, name: string, except?: string) {
  if (!name.trim()) return 'Enter a folder name.';
  if (UNSAFE.test(name)) return 'Use a single line without control characters.';
  if (Array.from(name.trim()).length > 60) return 'Use at most 60 characters.';
  if (folders.some((folder) => folder.workspace === workspace && folder.id !== except &&
      nameKey(folder.name) === nameKey(name))) return 'This project already has a folder with that name.';
}

export function samePin(a: PinMember, b: PinMember) {
  return a.id === b.id && a.createdAt === b.createdAt;
}

export function folderFor(folders: readonly PinFolder[], owner: PinOwner) {
  return folders.find((folder) => folder.workspace === owner.workspace &&
    folder.members.some((member) => samePin(member, owner)));
}

/** The pinned list is authoritative. A missing project in Home is never
 * evidence of an unpin. Keep exact identities until an explicit change. */
export function parsePinFolders(input: unknown, pinned: readonly string[]): PinFolder[] {
  if (!Array.isArray(input) || !pinned.length) return [];
  const result: PinFolder[] = [];
  const available = new Set(pinned);
  const seen = new Set<string>();
  let count = 0;
  for (const row of input.slice(0, LIMIT)) {
    if (!row || typeof row !== 'object') continue;
    const { id, workspace, name, members } = row;
    if (!valid(id, 96) || !valid(workspace, 4096) || normalizeProjectPath(workspace) !== workspace ||
        !valid(name, 128) || !Array.isArray(members) || result.some((folder) => folder.id === id) ||
        folderNameIssue(result, workspace, name)) continue;
    const kept: PinMember[] = [];
    for (const member of members.slice(0, MAX_MEMBERS)) {
      if (count >= MAX_MEMBERS) break;
      if (!valid(member?.id, 256) || !available.has(member.id) ||
          !Number.isSafeInteger(member.createdAt) || member.createdAt < 0) continue;
      const key = workspace + '\0' + member.id;
      if (seen.has(key)) continue;
      seen.add(key);
      kept.push({ id: member.id, createdAt: member.createdAt });
      count++;
    }
    const color = pinColor(row.color);
    if (kept.length) result.push({
      id, workspace, name: name.trim(), ...(color && { color }), collapsed: row.collapsed === true, members: kept,
    });
  }
  return result;
}

export function withoutUnpinned(folders: readonly PinFolder[], pinned: readonly string[]) {
  const keep = new Set(pinned);
  return folders.flatMap((folder) => {
    const members = folder.members.filter((member) => keep.has(member.id));
    return members.length === folder.members.length ? [folder] : members.length ? [{ ...folder, members }] : [];
  });
}

export type PinEdit =
  | { kind: 'rename'; folder: PinFolder; name: string; color?: PinColor | null }
  | { kind: 'collapse'; folder: PinFolder }
  | { kind: 'dissolve'; folder: PinFolder }
  | { kind: 'create'; owner: PinOwner; name: string; color?: PinColor | null }
  | { kind: 'assign'; owner: PinOwner; folder: PinFolder | null };

export function editPinFolders(folders: PinFolder[], edit: PinEdit): PinFolder[] {
  if (!('owner' in edit)) {
    const { folder } = edit;
    if (!folders.includes(folder)) return folders;
    if (edit.kind === 'dissolve') return folders.filter((f) => f !== folder);
    if (edit.kind === 'collapse') return folders.map((f) => f === folder ? { ...f, collapsed: !f.collapsed } : f);
    const color = edit.color === undefined ? folder.color : pinColor(edit.color);
    const name = edit.name.trim();
    if ((folder.name === name && folder.color === color) ||
        folderNameIssue(folders, folder.workspace, edit.name, folder.id)) return folders;
    const next = { ...folder, name };
    if (color) next.color = color;
    else delete next.color;
    return folders.map((f) => f === folder ? next : f);
  }
  const { owner } = edit;
  const prior = folderFor(folders, owner);
  if (edit.kind === 'assign') {
    if (edit.folder === (prior ?? null) || (edit.folder &&
        (edit.folder.workspace !== owner.workspace || !folders.includes(edit.folder)))) return folders;
  } else if (folderNameIssue(folders, owner.workspace, edit.name)) return folders;
  const member: PinMember = { id: owner.id, createdAt: owner.createdAt };
  const next = folders.flatMap((f) => {
    if (prior === f) {
      const members = f.members.filter((m) => !samePin(m, owner));
      return members.length ? [{ ...f, members }] : [];
    }
    if (edit.kind === 'assign' && edit.folder === f) {
      return [{ ...f, members: [...f.members, member], collapsed: false }];
    }
    return [f];
  });
  if (edit.kind === 'create') {
    let n = 1;
    while (folders.some((f) => f.id === 'pins-' + n)) n++;
    const color = pinColor(edit.color);
    next.push({ id: 'pins-' + n, workspace: owner.workspace, name: edit.name.trim(),
      ...(color && { color }), collapsed: false, members: [member] });
  }
  return next;
}

interface Block { folder?: PinFolder; rows: SidebarSessionRow[] }

/** Gather each folder at the first corresponding pin, keeping the live
 * newest-first order, loose pins and every worker under its actual root. */
export function pinBlocks(
  rows: readonly SidebarSessionRow[], workspace: string, folders: readonly PinFolder[],
  owners: ReadonlyMap<string, number>,
): Block[] | null {
  if (!folders.length || !rows.length || rows[0]?.workspacePath !== workspace) return null;
  const byId = new Map<string, PinFolder>();
  for (const folder of folders) {
    if (folder.workspace !== workspace) continue;
    for (const member of folder.members) {
      if (owners.get(member.id) === member.createdAt) byId.set(member.id, folder);
    }
  }
  if (!byId.size) return null;
  const blocks: Block[] = [];
  const groups = new Map<PinFolder, Block>();
  const represented = new Map<string, PinFolder>();
  for (const row of rows) {
    const id = row.session.id;
    if (row.workspacePath === workspace && !row.isChild && row.session.parent_id === null &&
        owners.get(id) === row.session.created_at && byId.has(id)) represented.set(id, byId.get(id)!);
    const folder = row.workspacePath === workspace && row.rootId ? represented.get(row.rootId) : undefined;
    let block = folder ? groups.get(folder) : blocks.at(-1);
    if (!block || block.folder !== folder) {
      block = { folder, rows: [] };
      if (folder) groups.set(folder, block);
      blocks.push(block);
    }
    block.rows.push(row);
  }
  return groups.size ? blocks : null;
}
