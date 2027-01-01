import { useLayoutEffect, useMemo, useState } from 'react';
import type { HomeSession } from '../contract';
import { homeSessionProject, homeSessionTitle } from './home';
import type { PaletteEntry } from './palette';
import { projectNameError } from './projectNames';
import type { projectChoices } from './quickProject';
import { quickScopeRows } from './quickSwitch';
import { searchPreferenceIds } from './search';
import { normalizeSessionId, SESSION_SHORT_ID_LENGTH, shortSessionId } from './sessionMentions';
import type { ReferenceInventory } from './sessionReference';
import { readSessionState, SESSION_STATE_STORAGE_KEY, type SessionUiState } from './sessionState';

/** Intersect the live inventory with current visibility in shared preferences.
 * Never render stale titles while storage is missing or cannot be read. */
function useStoredVisibility(enabled: boolean, archived = false) {
  const [stored, setStored] = useState<Pick<SessionUiState, 'hidden' | 'archived'> | null>(null);
  useLayoutEffect(() => {
    if (!enabled) {
      setStored(null);
      return;
    }
    const refresh = (event?: Event) => {
      if (event instanceof StorageEvent && event.key !== null && event.key !== SESSION_STATE_STORAGE_KEY) return;
      const latest = readSessionState();
      setStored(latest && { archived: latest.archived, hidden: latest.hidden });
    };
    refresh();
    window.addEventListener('storage', refresh);
    window.addEventListener('focus', refresh);
    return () => {
      window.removeEventListener('storage', refresh);
      window.removeEventListener('focus', refresh);
    };
  }, [enabled, archived]);
  return { stored, setStored };
}

export function useQuickVisibility(enabled: boolean, archived = false) {
  return useStoredVisibility(enabled, archived).stored;
}

// All can include local rows outside Home and remains useful during a turn.
// Only its visibility overlay is shared with the project and archive pickers.
export function usePaletteSessions(enabled: boolean, sessions: readonly HomeSession[]) {
  const { stored, setStored } = useStoredVisibility(enabled);
  const rows = useMemo(() => {
    if (!enabled) return sessions;
    if (!stored) return [];
    const excluded = new Set(searchPreferenceIds([...stored.hidden, ...stored.archived]));
    return sessions.filter(row => !excluded.has(row.id));
  }, [enabled, sessions, stored]);
  return {
    rows,
    current(row: HomeSession) {
      if (!enabled) return true;
      // A second window can change visibility before its storage event lands.
      const latest = readSessionState();
      if (latest && rows.includes(row) &&
          !searchPreferenceIds([...latest.hidden, ...latest.archived]).includes(row.id)) return true;
      setStored(latest && { archived: latest.archived, hidden: latest.hidden });
      return false;
    },
  };
}

export function useQuickSwitchRows(
  enabled: boolean, archived: boolean, rows: readonly HomeSession[] | undefined,
  inventory?: ReferenceInventory, blocked?: string,
) {
  const stored = useQuickVisibility(enabled, archived);
  const status = !enabled ? null : blocked || (inventory?.loading ? 'Checking sessions…'
    : !stored || inventory?.error || !inventory?.source ? 'Could not verify these sessions.' : null);
  const filtered = useMemo(() => {
    if (!enabled || status || !inventory || !stored || !rows) return [];
    const hidden = new Set(stored.hidden);
    const saved = new Set(stored.archived);
    return quickScopeRows(rows, inventory, archived)
      .filter((row) => !hidden.has(row.id) && saved.has(row.id) === archived);
  }, [enabled, status, inventory, stored, rows, archived]);
  return { filtered, status };
}

type RowLabel = { project: string; id?: string };
type Row = { entry: PaletteEntry; id: string; title: string; workspace: string; project: string };

const folded = (text: string) => text.normalize('NFKC').toLowerCase().replace(/\s+/gu, ' ').trim();

function groups(rows: Row[], key: (row: Row) => string) {
  const result = new Map<string, Row[]>();
  for (const row of rows) {
    const name = key(row);
    const group = result.get(name);
    if (group) group.push(row);
    else result.set(name, [row]);
  }
  return result.values();
}

// Prefer the same prefix as a session link. Imported IDs may share that
// prefix. Never rely on a short fragment unless it distinguishes the set.
function sessionTags(rows: Row[]) {
  const ids = [...new Set(rows.map(row => row.id))];
  const labels = new Map<string, string>();
  if (ids.length < 2) return labels;
  let tags = ids.map(id => '#' + shortSessionId(id));
  if (new Set(tags).size < ids.length) tags = ids.map(id => '…' + id.slice(-SESSION_SHORT_ID_LENGTH));
  if (new Set(tags).size < ids.length) {
    // Both ends repeat. Keep four-digit pieces in their original order,
    // skipping any that do not separate at least two more choices.
    const digits = ids.map(id => id.replaceAll('-', ''));
    const offsets: number[] = [];
    let distinct = 1;
    for (const start of [0, 28, 4, 24, 8, 20, 12, 16]) {
      const parts = [...offsets, start].sort((a, b) => a - b);
      const trial = digits.map(id => parts.map(index => id.slice(index, index + 4)).join('…'));
      const count = new Set(trial).size;
      if (count === distinct) continue;
      tags = trial;
      if (count === ids.length) break;
      distinct = count;
      offsets.push(start);
    }
  }
  ids.forEach((id, index) => labels.set(id, tags[index]!));
  return labels;
}

/** Derive hints solely from the displayed results. Repeated excerpts in one
 * chat count once. Only a confirmed project can contribute an alias or one
 * parent folder. The labels are never inputs to filtering or activation. */
export function quickSessionLabels(entries: readonly PaletteEntry[], choices: ReturnType<typeof projectChoices>) {
  const result = new Map<PaletteEntry, RowLabel>();
  const rows: Row[] = [];
  for (const entry of entries) {
    if (entry.kind === 'session') {
      const { id, workspace_path: workspace } = entry.session;
      if (!id || normalizeSessionId(id) !== id) continue;
      rows.push({ entry, id, workspace, title: homeSessionTitle(entry.session), project: homeSessionProject(entry.session) });
    } else if (entry.kind === 'message') {
      rows.push({ entry, id: entry.target.sessionId, workspace: entry.target.workspace, title: entry.title, project: '' });
    }
  }
  if (rows.length < 2) return result;
  const names = new Map(choices.map(choice => [choice.project.path, choice]));
  for (const group of groups(rows, row => JSON.stringify([row.entry.kind, folded(row.title), folded(row.project)]))) {
    if (group.length < 2 || group.every(row => row.id === group[0]?.id)) continue;
    for (const row of group) {
      const choice = names.get(row.workspace);
      if (row.entry.kind === 'session' && choice?.unique && !/[\\/]/.test(choice.project.name)) {
        row.project = choice.project.name;
      }
    }
    for (const matches of groups(group, row => folded(row.project))) {
      if (new Set(matches.map(row => row.workspace)).size < 2) continue;
      for (const row of matches) {
        if (!names.has(row.workspace) || row.workspace.startsWith('//')) continue;
        const parent = row.workspace.split('/').at(-2);
        const label = parent + ' / ' + row.project;
        if (parent && !/^[A-Za-z]:$/.test(parent) && !projectNameError(label)) row.project = label;
      }
    }
    // The project and date share a single ellipsized field. Long names
    // differing only at the end also need an ID outside that field.
    for (const matches of groups(group, row => [...folded(row.project)].slice(0, 12).join(''))) {
      const tags = sessionTags(matches);
      for (const row of matches) result.set(row.entry, { project: row.project, id: tags.get(row.id) });
    }
  }
  return result;
}
