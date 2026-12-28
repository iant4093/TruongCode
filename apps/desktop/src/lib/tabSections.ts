import { historyKey } from './historyNamespace';
import { normalizeProjectPath } from './projects';

// Local presentation only. A session stays in its section after the last
// tab closes. Duplicate views of the same chat share membership and retain
// their own tab IDs, recency and place on the reopen stack.
export interface TabSection {
  id: string;
  workspace: string;
  name: string;
  members: string[];
  folded: boolean;
  recentFolded: boolean;
}

export interface SectionTarget {
  workspace: string;
  sessionId: string;
}

export type SectionSurface = 'tabs' | 'recent';

export interface TabSelection {
  workspace: string;
  surface: SectionSurface;
  anchor: string;
  ids: string[];
}

export const TAB_SECTIONS_KEY = historyKey('truongcode.tab-sections.v1');
export const SECTION_NAME_LIMIT = 60;
const MAX_SECTIONS = 100;
const MAX_MEMBERS = 2000;
const MAX_STORAGE_LENGTH = 524288;
const UNSAFE = /[\u0000-\u001f\u007f-\u009f\u2028-\u202e\u2066-\u2069]/;

function valid(value: unknown, limit: number): value is string {
  return typeof value === 'string' && value.length > 0 && value.length <= limit &&
    !!value.trim() && !UNSAFE.test(value);
}

function comparable(name: string) {
  return name.trim().normalize('NFC').toLowerCase();
}

export function sectionNameError(sections: readonly TabSection[], workspace: string, name: string, except?: string) {
  const trimmed = name.trim();
  if (!trimmed) return 'Enter a section name.';
  if (UNSAFE.test(name)) return 'Use a single line without control characters.';
  if (Array.from(trimmed).length > SECTION_NAME_LIMIT) return 'Use at most ' + SECTION_NAME_LIMIT + ' characters.';
  const key = comparable(trimmed);
  if (sections.some((s) => s.workspace === workspace && s.id !== except && comparable(s.name) === key)) {
    return 'A section in this workspace already has that name.';
  }
}

export function defaultSectionName(sections: readonly TabSection[], workspace: string) {
  let number = 1;
  let name = 'New section';
  while (sectionNameError(sections, workspace, name)) name = 'New section ' + ++number;
  return name;
}

export function parseTabSections(raw: string | null): TabSection[] {
  if (!raw || raw.length > MAX_STORAGE_LENGTH) return [];
  let list: unknown;
  try {
    list = JSON.parse(raw);
  } catch {
    return [];
  }
  if (!Array.isArray(list)) return [];
  const sections: TabSection[] = [];
  const seen = new Map<string, Set<string>>();
  let count = 0;
  for (const item of list) {
    if (sections.length >= MAX_SECTIONS || count >= MAX_MEMBERS) break;
    if (!item || typeof item !== 'object') continue;
    const { id, workspace, name, members } = item;
    if (!valid(id, 120) || !valid(workspace, 4096) || !valid(name, 256) || !Array.isArray(members) ||
        sectionNameError(sections, workspace, name) || sections.some((s) => s.id === id)) continue;
    const assigned = seen.get(workspace) ?? new Set<string>();
    const ids: string[] = [];
    for (const session of members) {
      if (count >= MAX_MEMBERS) break;
      if (!valid(session, 256) || assigned.has(session)) continue;
      assigned.add(session);
      ids.push(session);
      count++;
    }
    if (!ids.length) continue;
    seen.set(workspace, assigned);
    sections.push({
      id, workspace, name: name.trim(), members: ids,
      folded: item.folded === true, recentFolded: item.recentFolded === true,
    });
  }
  return sections;
}

export function loadTabSections(): TabSection[] {
  try {
    return parseTabSections(localStorage.getItem(TAB_SECTIONS_KEY));
  } catch {
    return [];
  }
}

export function sameSections(a: readonly TabSection[], b: readonly TabSection[], includeFolds = true) {
  return a.length === b.length && a.every((section, i) => {
    const other = b[i]!;
    return section.workspace === other.workspace && section.id === other.id && section.name === other.name &&
      (!includeFolds || section.folded === other.folded && section.recentFolded === other.recentFolded) &&
      section.members.length === other.members.length && section.members.every((id, j) => id === other.members[j]);
  });
}

// Reject stale writes from an older menu or another open window. Never
// silently truncate the user's previous sections to fit a new one.
export function saveTabSections(before: readonly TabSection[], next: readonly TabSection[]): 'ok' | 'stale' | 'full' {
  try {
    const source = localStorage.getItem(TAB_SECTIONS_KEY);
    if (source !== null && source.length > MAX_STORAGE_LENGTH) return 'full';
    const current = parseTabSections(source);
    // A partial read can be displayed safely, but replacing it could erase
    // sections or memberships the parser skipped. Only write complete data.
    if (source !== null) {
      const rows: unknown = JSON.parse(source);
      if (!Array.isArray(rows) || rows.length !== current.length ||
          rows.some((row, i) => !Array.isArray(row?.members) || row.members.length !== current[i]?.members.length ||
            [row.folded, row.recentFolded].some((v) => v !== undefined && typeof v !== 'boolean'))) return 'full';
    }
    if (!sameSections(current, before)) return 'stale';
    const raw = JSON.stringify(next);
    const canonical = parseTabSections(raw);
    if (raw.length > MAX_STORAGE_LENGTH || !sameSections(canonical, next)) return 'full';
    if (localStorage.getItem(TAB_SECTIONS_KEY) !== source) return 'stale';
    if (next.length) localStorage.setItem(TAB_SECTIONS_KEY, JSON.stringify(canonical));
    else localStorage.removeItem(TAB_SECTIONS_KEY);
    return 'ok';
  } catch {
    return 'full';
  }
}

export function sectionFor(sections: readonly TabSection[], target: SectionTarget) {
  return sections.find((section) => section.workspace === target.workspace &&
    section.members.includes(target.sessionId));
}

export function ungroupSessions(sections: TabSection[], workspace: string, ids: readonly string[]) {
  const remove = new Set(ids);
  let changed = false;
  const next = sections.flatMap((section) => {
    if (section.workspace !== workspace) return [section];
    const members = section.members.filter((id) => !remove.has(id));
    if (members.length === section.members.length) return [section];
    changed = true;
    return members.length ? [{ ...section, members }] : [];
  });
  return changed ? next : sections;
}

export type SectionEdit =
  | { kind: 'create'; workspace: string; ids: string[]; name: string; before?: string }
  | { kind: 'add'; workspace: string; ids: string[]; section: string }
  | { kind: 'ungroup'; workspace: string; ids: string[] }
  | { kind: 'rename'; section: string; name: string }
  | { kind: 'remove'; section: string }
  | { kind: 'fold'; section: string; surface: SectionSurface }
  | { kind: 'move'; section: string; delta: -1 | 1; member?: string };

function swap<T>(list: T[], a: number, b: number) {
  if (a < 0 || b < 0 || b >= list.length || a >= list.length) return list;
  const result = list.slice();
  result[a] = list[b]!;
  result[b] = list[a]!;
  return result;
}

export function editTabSections(sections: TabSection[], edit: SectionEdit): TabSection[] {
  if (edit.kind === 'ungroup') return ungroupSessions(sections, edit.workspace, edit.ids);
  if (edit.kind === 'create') {
    if (!edit.ids.length || sectionNameError(sections, edit.workspace, edit.name)) return sections;
    const next = ungroupSessions(sections, edit.workspace, edit.ids).slice();
    const index = next.findIndex((s) => s.workspace === edit.workspace && s.id === edit.before);
    let n = 1;
    while (sections.some((s) => s.id === 'section-' + n)) n++;
    next.splice(index < 0 ? next.length : index, 0, {
      id: 'section-' + n, workspace: edit.workspace, name: edit.name.trim(),
      members: [...new Set(edit.ids)], folded: false, recentFolded: false,
    });
    return next;
  }
  const current = sections.find((s) => s.id === edit.section);
  if (!current) return sections;
  const replace = (patch: Partial<TabSection>) => sections.map((s) => s === current ? { ...s, ...patch } : s);
  switch (edit.kind) {
    case 'rename':
      if (current.name === edit.name.trim() ||
          sectionNameError(sections, current.workspace, edit.name, current.id)) return sections;
      return replace({ name: edit.name.trim() });
    case 'remove':
      return sections.filter((s) => s !== current);
    case 'fold':
      return replace(edit.surface === 'recent' ? { recentFolded: !current.recentFolded } : { folded: !current.folded });
    case 'add': {
      if (current.workspace !== edit.workspace) return sections;
      const members = new Set(current.members);
      const moving = [...new Set(edit.ids)].filter((id) => !members.has(id));
      if (!moving.length) return sections;
      return ungroupSessions(sections, edit.workspace, moving).map((s) => s === current
        ? { ...s, members: [...s.members, ...moving], folded: false, recentFolded: false } : s);
    }
    case 'move': {
      if (edit.member !== undefined) {
        const from = current.members.indexOf(edit.member);
        const members = swap(current.members, from, from + edit.delta);
        return members === current.members ? sections : replace({ members });
      }
      const local = sections.filter((s) => s.workspace === current.workspace);
      const other = local[local.indexOf(current) + edit.delta];
      return other ? swap(sections, sections.indexOf(current), sections.indexOf(other)) : sections;
    }
  }
}

// Range selection follows the visible order in one workspace. Hidden rows,
// duplicated views, and sessions in other workspaces never extend the range.
export function selectForSection(
  prior: TabSelection | null, target: SectionTarget, surface: SectionSurface, visible: readonly string[],
  active: string | null, range: boolean,
): TabSelection | null {
  const order = [...new Set(visible)];
  const to = order.indexOf(target.sessionId);
  if (to < 0) return prior;
  const same = prior?.workspace === target.workspace && prior.surface === surface ? prior : null;
  let anchor = target.sessionId;
  let ids: string[];
  if (range) {
    const candidate = same?.anchor ?? active;
    if (candidate && order.includes(candidate)) anchor = candidate;
    const from = order.indexOf(anchor);
    ids = order.slice(Math.min(from, to), Math.max(from, to) + 1);
  } else {
    const picked = new Set(same?.ids);
    if (!picked.delete(target.sessionId)) picked.add(target.sessionId);
    ids = order.filter((id) => picked.has(id));
  }
  return ids.length ? { workspace: target.workspace, surface, anchor, ids } : null;
}

export interface SectionBlock<T> {
  section: TabSection | null;
  rows: T[];
}

/** Gather at the first member. Only section slots in the same workspace can
 * exchange places. The order of ungrouped chats, duplicate views, and a
 * parent's related worker rows is stable. */
export function sectionBlocks<T>(
  rows: readonly T[], sections: readonly TabSection[], target: (row: T) => SectionTarget | null,
): SectionBlock<T>[] {
  const byWorkspace = new Map<string, Map<string, { section: TabSection; rank: number }>>();
  const blocks = new Map<string, SectionBlock<T>>();
  for (const section of sections) {
    const index = byWorkspace.get(section.workspace) ?? new Map();
    section.members.forEach((id, rank) => index.set(id, { section, rank }));
    byWorkspace.set(section.workspace, index);
  }
  const rank = new Map<T, number>();
  const slots: SectionBlock<T>[] = [];
  for (const row of rows) {
    const owner = target(row);
    const member = owner && byWorkspace.get(owner.workspace)?.get(owner.sessionId);
    if (!member) {
      slots.push({ section: null, rows: [row] });
      continue;
    }
    rank.set(row, member.rank);
    let block = blocks.get(member.section.id);
    if (!block) {
      block = { section: member.section, rows: [] };
      blocks.set(member.section.id, block);
      slots.push(block);
    }
    block.rows.push(row);
  }
  const ordered = new Map<string, SectionBlock<T>[]>();
  for (const section of sections) {
    const block = blocks.get(section.id);
    if (!block) continue;
    block.rows.sort((a, b) => rank.get(a)! - rank.get(b)!);
    const local = ordered.get(section.workspace) ?? [];
    local.push(block);
    ordered.set(section.workspace, local);
  }
  return slots.map((slot) => slot.section ? ordered.get(slot.section.workspace)!.shift()! : slot);
}

type SessionRow = { id: string; parent_id: string | null };

/** The displayed board outranks a cached overview after a move. No synthetic
 * draft or inferred workspace for a tab whose metadata hasn't arrived yet. */
export function sectionOwners(
  workspace: string, sessions: readonly SessionRow[], active: SessionRow | null,
  overview: readonly (SessionRow & { workspace_path: string })[], excluded: readonly string[],
) {
  const owners = new Map<string, SectionTarget>();
  const blocked = new Set(excluded);
  function add(session: SessionRow, path: string) {
    const root = normalizeProjectPath(path);
    if (session.parent_id !== null || blocked.has(session.id) || !valid(root, 4096)) owners.delete(session.id);
    else owners.set(session.id, { workspace: root, sessionId: session.id });
  }
  for (const row of overview) add(row, row.workspace_path);
  for (const row of sessions) add(row, workspace);
  if (active) add(active, workspace);
  return owners;
}

export function orderedSectionTabs<T extends { sessionId: string }>(
  tabs: T[], sections: readonly TabSection[], owners: ReadonlyMap<string, SectionTarget>,
): T[] {
  if (sections.length === 0 || tabs.length < 2) return tabs;
  const blocks = sectionBlocks(tabs, sections, (row) => owners.get(row.sessionId) ?? null);
  const ordered = blocks.flatMap((block) => block.rows);
  return ordered.every((row, i) => tabs[i] === row) ? tabs : ordered;
}
