import { NAME_LIMIT, projectNameError, type ProjectNames } from './projectNames';
import { workspaceBasename } from './view';
import { TERMINAL_MAX_TABS, type TerminalTab } from './terminal';
import type { TerminalSplit } from './terminalSplit';

// A project holds only attached, live terminals. The runtime keeps its bounded
// xterm buffer and original DOM, never serialized or shared with the next pane.
export interface TerminalProject<T> {
  entries: { tab: TerminalTab & { id: string }; runtime: T }[];
  active: number;
  split: TerminalSplit | null;
  ratio: number;
}

export function projectSelection<T>(
  project: TerminalProject<T>, keep: (id: string) => boolean,
): TerminalProject<T> | null {
  const entries = project.entries.filter(({ tab }) => keep(tab.id));
  if (!entries.length) return null;
  const has = (key: number) => entries.some(({ tab }) => tab.key === key);
  return {
    entries, active: has(project.active) ? project.active : entries[0]!.tab.key,
    split: project.split?.every(has) ? project.split : null, ratio: project.ratio,
  };
}

export function validTerminalCandidates(ids: string[]): boolean {
  return ids.length > 0 && ids.length <= TERMINAL_MAX_TABS && new Set(ids).size === ids.length &&
    ids.every(id => typeof id === 'string' && !!id.trim());
}

/** Unknown or duplicate IDs invalidate the entire response, even a valid prefix. */
export function verifiedTerminalIds(requested: string[], reply: unknown): Set<string> | null {
  if (!Array.isArray(reply) || !validTerminalCandidates(requested) || reply.length > requested.length) return null;
  const accepted = new Set<string>();
  for (const id of reply) {
    if (typeof id !== 'string' || accepted.has(id) || !requested.includes(id)) return null;
    accepted.add(id);
  }
  return accepted;
}

export function parkedTerminalLimit<T>(
  projects: Map<string, TerminalProject<T>>, tabs: TerminalTab[] = [],
): boolean {
  if (!projects.size) return false;
  let live = tabs.filter(tab => tab.status === 'starting' || tab.status === 'running').length;
  for (const project of projects.values()) live += project.entries.length;
  return live >= TERMINAL_MAX_TABS;
}

/** Only this presentation data goes to the dialog. Slot numbers refer to one
 * snapshot, never to a PTY ID or a reusable shell title. */
export interface TerminalProjectChoice {
  label: string;
  slots: number[];
  ambiguous: boolean;
}

function boundedProjectLabel(name: string): string {
  const points = [...name];
  const label = points.length <= NAME_LIMIT ? name : points.slice(0, NAME_LIMIT - 1).join('') + '…';
  return projectNameError(label) ? '' : label;
}

export function otherTerminalProjects<T>(
  projects: ReadonlyMap<string, TerminalProject<T>>, current: string, names?: ProjectNames,
) {
  const rows: TerminalProjectChoice[] = [];
  const targets: { workspace: string; id: string }[] = [];
  for (const [workspace, project] of projects) {
    if (workspace === current) continue;
    const label = boundedProjectLabel(names?.get(workspace) ?? workspaceBasename(workspace));
    const slots = project.entries.map(({ tab }) => targets.push({ workspace, id: tab.id }) - 1);
    rows.push({ label, slots, ambiguous: false });
  }
  const keys = () => rows.map(row => row.label.normalize('NFKC').toLowerCase().replace(/\s+/gu, ' ').trim());
  const original = keys();
  for (const [index, row] of rows.entries()) {
    const name = original[index];
    if (!name || original.indexOf(name) === original.lastIndexOf(name)) continue;
    // One parent folder can distinguish matching basenames. Never reveal the
    // entire project path or assume equal display names identify equal roots.
    const path = targets[row.slots[0]].workspace;
    const parent = path.split(/[\\/]+/).filter(Boolean).at(-2);
    if (parent && !/^[A-Za-z]:$/.test(parent)) row.label = boundedProjectLabel(parent + ' / ' + row.label);
  }
  const final = keys();
  for (const [index, row] of rows.entries()) {
    const name = final[index];
    row.ambiguous = !name || final.indexOf(name) !== final.lastIndexOf(name);
  }
  return { rows, targets };
}

/** Resolve the complete reviewed set or nothing. In particular, never apply
 * an old selection to a shorter or re-numbered group after a terminal exits. */
export function selectedTerminals(
  review: ReturnType<typeof otherTerminalProjects>, slots: readonly number[],
) {
  if (!slots.length || slots.length > TERMINAL_MAX_TABS || new Set(slots).size !== slots.length) return null;
  const allowed = new Set(review.rows.flatMap(row => row.ambiguous ? [] : row.slots));
  if (slots.some(slot => !allowed.has(slot))) return null;
  const selected = review.targets.filter((_, index) => slots.includes(index));
  if (selected.some(({ id }) => review.targets.filter(row => row.id === id).length !== 1)) return null;
  return selected.length === slots.length && validTerminalCandidates(selected.map(row => row.id)) ? selected : null;
}
