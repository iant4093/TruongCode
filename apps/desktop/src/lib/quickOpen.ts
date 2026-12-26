import type { WorkspaceFileMatch } from '../contract';
import { validTabPath, type FileTabs } from './fileTabs';
import { fileQueryTarget } from './files';
import { exactFileRows, fullFileQuery } from './fileQueryPath';
import { matchesFileLabel } from './filePathCopy';
import { mentionablePath } from './fileMention';
import { visibleWorkspacePath } from './visiblePath';

export const quickOpenScopes = ['workspace', 'open', 'closed'] as const;
export type QuickOpenScope = typeof quickOpenScopes[number];
export type TabScope = Exclude<QuickOpenScope, 'workspace'>;

/** A line/column is a viewer instruction, never part of an inserted path.
 * Tab names alone cannot establish that the path still belongs to Files. */
export function quickMentionPath(workspace: string | undefined, scope: QuickOpenScope,
  selected: WorkspaceFileMatch | undefined, listed: readonly WorkspaceFileMatch[]) {
  if (scope !== 'workspace' || !workspace || !selected || !matchesFileLabel(selected) ||
      !mentionablePath(selected.path) || !visibleWorkspacePath(workspace, selected.path)) return null;
  const rows = listed.filter(row => row.path === selected.path);
  return rows.length === 1 && matchesFileLabel(rows[0]) ? selected.path : null;
}

export function nextQuickOpenScope(scope: QuickOpenScope, reverse: boolean): QuickOpenScope {
  const n = quickOpenScopes.length;
  return quickOpenScopes[(quickOpenScopes.indexOf(scope) + (reverse ? n - 1 : 1)) % n];
}

const fold = (s: string) => s.normalize('NFC').toLowerCase();

function fileRow(path: string): WorkspaceFileMatch {
  const at = path.lastIndexOf('/');
  return { path, dir: at < 0 ? '' : path.slice(0, at), name: path.slice(at + 1) };
}

/** Match only the current owner's bounded, validated names. Never treat
 * search text as a path or issue filesystem requests for local scopes. */
export function matchFileTabs(tabs: FileTabs, scope: TabScope, query: string) {
  const { active } = tabs;
  const closed = scope === 'closed';
  const source = closed ? tabs.closed : tabs.paths;
  const available = source.filter(p => validTabPath(p) && (!closed || !tabs.paths.includes(p)));
  const full = fullFileQuery(tabs.workspace, query);
  if (full !== undefined) {
    const matches = full ? exactFileRows(full, available.map(fileRow)) : [];
    if (!full || (full.literal && matches[0]?.path === full.literal)) {
      return { query: full?.literal ?? '', line: undefined, column: undefined, matches };
    }
    return { ...full, matches };
  }
  const paths = [...new Set(available)];
  if (!closed && active && paths.includes(active)) {
    paths.splice(paths.indexOf(active), 1);
    paths.unshift(active);
  }

  // An existing literal file named e.g. "guide#L7" wins over a jump to
  // "guide". An additional suffix still jumps inside the literal file.
  const raw = query.trim().replace(/\\/g, '/').replace(/^\.\//, '');
  const target = paths.includes(raw) ? { query: raw, line: undefined } : fileQueryTarget(raw);
  const needle = fold(target.query);
  const rows: { rank: number; file: WorkspaceFileMatch }[] = [];
  if (needle.length <= 4096) {
    const terms = needle.split(/\s+/u);
    for (const path of paths) {
      const normalized = fold(path);
      if (!terms.every((term) => normalized.includes(term))) continue;
      const file = fileRow(path);
      const name = fold(file.name);
      const rank = !needle ? 0 : path === target.query ? 0 : normalized === needle ? 1
        : file.name === target.query ? 2 : name === needle ? 3 : name.startsWith(needle) ? 4
        : name.includes(needle) ? 5 : normalized.includes(needle) ? 6 : 7;
      rows.push({ rank, file });
    }
  }
  // A stable sort keeps tab order and newest-closed-first order on ties.
  return { ...target, matches: rows.sort((a, b) => a.rank - b.rank).map((row) => row.file) };
}
