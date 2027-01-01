// Open files belong to the project + root chat. Keep only normalized relative
// paths on disk. Every activation goes through read_workspace_file again.
import { historyKey } from './historyNamespace';
import type { KeyboardEvent, MouseEvent } from 'react';
import type { WorkspaceFileMatch } from '../contract';
import type { WorkbenchState } from './workbench';
import type { FileViewModeChoice } from './filePreview';
import type { MarkdownPosition } from './markdownPosition';
import { rootSessionIdFor } from './accessMode';
import { normalizeRelativeWatchPath } from './workspaceWatch';
import { chordFromEvent, fixedTabIndex, paneTabAlias, type EffectiveKeymap, type KeymapActionId } from './keymap';

export const FILE_TABS_KEY = historyKey('truongcode.ui.fileTabs.v1');
export const FILE_TAB_LIMIT = 24;
const CLOSED_LIMIT = 12;
const SESSION_LIMIT = 32;

export interface FileTabs {
  workspace: string;
  root: string | null;
  paths: string[];
  active: string | null;
  closed: string[];
}

export type FileTabAction =
  | { type: 'open' | 'close' | 'keep' | 'closeRight'; path: string }
  | { type: 'move'; path: string; to: number }
  | { type: 'step'; delta: -1 | 1 }
  | { type: 'reopen' };

type Owner = Pick<FileTabs, 'workspace' | 'root'>;
type Board = Pick<WorkbenchState, 'workspacePath' | 'activeSessionId' | 'activeSession' | 'sessions'>;

function sameOwner(a: Owner, b: Owner): boolean {
  return a.workspace === b.workspace && a.root === b.root;
}

export function filesForBoard(all: readonly FileTabs[], board: Board): FileTabs {
  const { activeSessionId: id, activeSession, sessions, workspacePath: workspace } = board;
  const session = activeSession?.id === id ? activeSession : sessions.find((row) => row.id === id);
  const root = session?.parent_id ? rootSessionIdFor(sessions, session.parent_id) : id;
  return all.find((group) => sameOwner(group, { workspace, root })) ??
    { workspace, root, paths: [], active: null, closed: [] };
}

export function putFileTabs(all: readonly FileTabs[], tabs: FileTabs): FileTabs[] {
  return [tabs, ...all.filter((item) => !sameOwner(item, tabs))].slice(0, SESSION_LIMIT);
}

export function adoptDraftFiles(all: FileTabs[], workspace: string, root: string): FileTabs[] {
  const draft = all.find((group) => group.workspace === workspace && group.root === null);
  if (!draft || all.some((group) => sameOwner(group, { workspace, root }))) return all;
  return putFileTabs(all.filter((group) => group !== draft), { ...draft, root });
}

export function validTabPath(path: unknown): path is string {
  return typeof path === 'string' && path.length <= 4096 && path !== '.' &&
    !/[\u0000-\u001f\u007f\ud800-\udfff]|^[a-z]:/iu.test(path) && normalizeRelativeWatchPath(path) === path;
}

/** Resolve against the displayed strip, including a temporary dock preview.
 * Keep missing positions local so they cannot select an unrelated chat. */
export function fileTabNavigation(
  event: globalThis.KeyboardEvent, keymap: EffectiveKeymap, action: KeymapActionId | null, count: number,
): { index: number } | { delta: -1 | 1 } | null {
  if (event.defaultPrevented || event.isComposing || event.keyCode === 229 ||
      event.getModifierState?.('AltGraph') || /^(Dead|Process|Unidentified|Compose)$/.test(event.key)) return null;
  if (action === 'prevTab' || action === 'nextTab') return { delta: action === 'prevTab' ? -1 : 1 };
  if (action) return null;
  const index = fixedTabIndex(event, keymap.isMac);
  if (index !== null) return { index: index === 8 ? count - 1 : index };
  const alias = paneTabAlias(chordFromEvent(event, keymap.isMac), keymap);
  return alias ? { delta: alias === 'prevTab' ? -1 : 1 } : null;
}

export function fileTabFocus(target: EventTarget | null, panel: HTMLElement | null) {
  return target instanceof HTMLElement && target === document.activeElement && target.isConnected &&
    panel?.contains(target) && !document.hidden &&
    !target.closest('[hidden],[inert],[aria-hidden="true"],input,textarea,select,[contenteditable],' +
      '[role="textbox"],[role="searchbox"],[role="combobox"],[role="menu"]') &&
    !Array.from(document.querySelectorAll('[aria-modal="true"],dialog[open],[role="menu"]'))
      .some(overlay => !overlay.contains(target));
}

export function fileNumberShortcuts(index: number, count: number, isMac: boolean) {
  const mod = isMac ? 'Meta' : 'Control';
  return (index < 8 ? ` ${mod}+${index + 1}` : '') + (index === count - 1 ? ` ${mod}+9` : '');
}

/** Horizontal scrolling can leave focus on an invisible label or close
 * button. Reveal that exact tab and wait for a new gesture. */
export function fileTabVisible(button: HTMLElement, strip: HTMLElement): boolean {
  const cell = button.parentElement;
  if (cell?.parentElement !== strip || !strip.isConnected || document.hidden || button.closest('[hidden],[inert]')) {
    return false;
  }
  const view = strip.getBoundingClientRect();
  const tab = cell.getBoundingClientRect();
  // Compare in the same coordinate space even under fractional zoom.
  if (tab.left >= Math.max(0, view.left) - 1 && tab.right <= Math.min(window.innerWidth, view.right) + 1) return true;
  cell.scrollIntoView?.({ block: 'nearest', inline: 'nearest' });
  return false;
}

/** Zero-detail clicks include Space released after scrolling and assistive activation. */
export function guardFileTabAction(event: KeyboardEvent<HTMLDivElement> | MouseEvent<HTMLDivElement>) {
  const button = event.target;
  if (!(button instanceof HTMLButtonElement) || event.defaultPrevented) return;
  const keyboard = 'key' in event;
  if (keyboard ? !['Enter', ' ', 'Delete', 'ContextMenu'].includes(event.key) &&
      !(event.shiftKey && event.key === 'F10') : event.detail !== 0) return;
  if ((!keyboard || (!event.repeat && document.activeElement === button)) &&
      fileTabVisible(button, event.currentTarget)) return;
  event.preventDefault();
  event.stopPropagation();
}

/** Translate a gap in the on-screen strip to an index after removing the source. */
export function fileTabDropIndex(
  items: readonly { left: number; width: number }[], x: number, source: number,
): number | null {
  if (!Number.isFinite(x) || !Number.isInteger(source) || source < 0 || source >= items.length) return null;
  const gap = items.findIndex((item) => x < item.left + item.width / 2);
  const to = gap < 0 ? items.length - 1 : gap > source ? gap - 1 : gap;
  return to === source ? null : to;
}

export function changeFileTabs(tabs: FileTabs, action: FileTabAction): FileTabs {
  const { paths, active, closed } = tabs;
  switch (action.type) {
    case 'reopen':
      return closed.length ? changeFileTabs(tabs, { type: 'open', path: closed[0]! }) : tabs;
    case 'step': {
      if (!active || paths.length < 2) return tabs;
      const index = (paths.indexOf(active) + action.delta + paths.length) % paths.length;
      return { ...tabs, active: paths[index]! };
    }
    case 'move': {
      const from = paths.indexOf(action.path);
      if (from < 0 || from === action.to || !Number.isInteger(action.to) ||
          action.to < 0 || action.to >= paths.length) return tabs;
      const moved = [...paths];
      moved.splice(from, 1);
      moved.splice(action.to, 0, action.path);
      return { ...tabs, paths: moved };
    }
    case 'open': {
      const { path } = action;
      if (path === active || !validTabPath(path)) return tabs;
      if (paths.includes(path)) return { ...tabs, active: path };
      const history = closed.filter((item) => item !== path);
      const next = [...paths, path];
      if (next.length > FILE_TAB_LIMIT) {
        const [evicted] = next.splice(paths.findIndex((item) => item !== active), 1);
        history.unshift(evicted!);
      }
      return { ...tabs, paths: next, active: path, closed: history.slice(0, CLOSED_LIMIT) };
    }
    case 'closeRight': {
      const index = paths.indexOf(action.path);
      if (index < 0 || index === paths.length - 1) return tabs;
      const removed = paths.slice(index + 1);
      return {
        ...tabs, active: active && removed.includes(active) ? action.path : active,
        paths: paths.slice(0, index + 1), closed: [...removed, ...closed].slice(0, CLOSED_LIMIT),
      };
    }
    case 'keep':
    case 'close': {
      const index = paths.indexOf(action.path);
      if (index === -1) return tabs;
      const keep = action.type === 'keep';
      const others = paths.filter((item) => item !== action.path);
      const removed = keep ? others : [action.path];
      const next = keep ? action.path : action.path === active
        ? others[index] ?? others[index - 1] ?? null : active;
      return {
        ...tabs, active: next, paths: keep ? [action.path] : others,
        closed: [...removed, ...closed].slice(0, CLOSED_LIMIT),
      };
    }
  }
}

/**
 * Editing the Files strip never opens the active neighbor. A temporary
 * preview lives outside the saved set, so a group close cannot put it in
 * history or retire it as a side effect of changing the saved active path.
 */
export function editDockFileTabs(tabs: FileTabs, current: string | null, action: FileTabAction) {
  if (action.type === 'open' || action.type === 'step' || action.type === 'reopen') return null;
  const next = changeFileTabs(tabs, action);
  const retire = current !== null && ((action.type === 'close' && current === action.path) ||
    (tabs.paths.includes(current) && !next.paths.includes(current)));
  return next === tabs && !retire ? null : { next, retire };
}

export function activeFilePaths(tabs: FileTabs): string[] {
  const { paths, active } = tabs;
  if (!active || paths.length > FILE_TAB_LIMIT || !paths.includes(active)) return [];
  return [...new Set([active, ...paths])];
}

export function recentFileMatches(tabs: FileTabs): WorkspaceFileMatch[] {
  return activeFilePaths(tabs).slice(0, 5).map((path) => {
    const slash = path.lastIndexOf('/');
    return { path, name: path.slice(slash + 1), dir: slash < 0 ? '' : path.slice(0, slash) };
  });
}

function pathsFrom(raw: unknown, limit: number, exclude: readonly string[] = []): string[] {
  if (!Array.isArray(raw)) return [];
  const result = new Set<string>();
  for (const path of raw) {
    if (validTabPath(path) && !exclude.includes(path)) result.add(path);
    if (result.size === limit) break;
  }
  return [...result];
}

export function loadFileTabs(): FileTabs[] {
  const all: FileTabs[] = [];
  try {
    const rows: unknown = JSON.parse(localStorage.getItem(FILE_TABS_KEY) ?? '[]');
    if (!Array.isArray(rows)) return [];
    for (const row of rows) {
      if (!row || typeof row.workspace !== 'string' || !row.workspace.trim() ||
          row.workspace.length > 4096 || (row.root !== null && (typeof row.root !== 'string' ||
            !row.root.trim() || row.root.length > 128)) ||
          all.some((group) => sameOwner(group, row))) continue;
      const paths = pathsFrom(row.paths, FILE_TAB_LIMIT);
      const closed = pathsFrom(row.closed, CLOSED_LIMIT, paths);
      if (!paths.length && !closed.length) continue;
      const active = paths.includes(row.active) ? row.active : paths[0] ?? null;
      all.push({ workspace: row.workspace, root: row.root, paths, active, closed });
      if (all.length === SESSION_LIMIT) break;
    }
  } catch { /* Storage may be corrupt, disabled or unavailable. */ }
  return all;
}

export function saveFileTabs(tabs: readonly FileTabs[]): void {
  try {
    localStorage.setItem(FILE_TABS_KEY, JSON.stringify(tabs));
  } catch { /* Continue with the in-memory tabs. */ }
}

// Position is a bounded in-memory hint. No DOM nodes, snapshots or media.
export interface FilePosition {
  mode: FileViewModeChoice | 'reader';
  markdown?: MarkdownPosition;
  left: number;
  top: number;
}

export function rememberFilePosition(cache: Map<string, FilePosition>, key: string, position: FilePosition) {
  cache.delete(key);
  cache.set(key, position);
  if (cache.size > 64) cache.delete(cache.keys().next().value!);
}
