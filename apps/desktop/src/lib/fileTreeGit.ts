import type { WorkspaceTreeListing } from '../contract';
import { validTabPath } from './fileTabs';

export interface FileGitBadge {
  mark: string;
  label: string;
  tone: 'added' | 'changed' | 'untracked' | 'conflict' | 'folder';
}

export interface TreeGitStatus {
  files: ReadonlyMap<string, FileGitBadge>;
  folders: ReadonlySet<string>;
  partial: boolean;
}

export const changedFolder: FileGitBadge = {
  mark: '•', label: 'Contains Git changes', tone: 'folder',
};

export function gitTicket(value: unknown): string | undefined {
  return typeof value === 'string' && /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/.test(value)
    ? value : undefined;
}

// The host asks for porcelain v1 with rename detection disabled. Never use
// arbitrary native text as an accessible label or tooltip.
function badge(code: unknown): FileGitBadge | null {
  if (code === '??') return { mark: '?', label: 'Untracked', tone: 'untracked' };
  if (typeof code !== 'string' || code.length !== 2) return null;
  if (/^(DD|AU|UD|UA|DU|AA|UU)$/.test(code)) {
    return { mark: '!', label: 'Merge conflict', tone: 'conflict' };
  }
  if (!/^(D | [MTDA]|[MAT][ MTD])$/.test(code)) return null;
  const state = code[0] === ' ' ? 'unstaged' : code[1] === ' ' ? 'staged' : 'staged and unstaged';
  if (code.includes('D')) return { mark: 'D', label: 'Deleted, ' + state, tone: 'changed' };
  if (code.includes('A')) return { mark: 'A', label: 'Added, ' + state, tone: 'added' };
  if (code.includes('T')) return { mark: 'T', label: 'File type changed, ' + state, tone: 'changed' };
  return { mark: 'M', label: 'Modified, ' + state, tone: 'changed' };
}

/** Resolve indices only against the matching response. The filter can
 * return additional paths which must never inherit a basename's badge. */
export function treeGitStatus(listing: WorkspaceTreeListing, requested?: string): TreeGitStatus | null {
  const status = listing.git_status;
  if (!requested || gitTicket(listing.git_ticket) !== requested || !status ||
      typeof status.partial !== 'boolean' || !Array.isArray(status.changes) ||
      status.changes.length > listing.files.length || listing.files.length > 2000 ||
      typeof listing.truncated !== 'boolean' ||
      new Set(listing.files.map(file => file.path)).size !== listing.files.length) return null;
  const files = new Map<string, FileGitBadge>();
  const folders = new Set<string>();
  for (const entry of status.changes) {
    if (!Array.isArray(entry) || entry.length !== 2 || !Number.isInteger(entry[0])) return null;
    const path = listing.files[entry[0]]?.path;
    const marker = badge(entry[1]);
    if (!marker || !validTabPath(path) || files.has(path) ||
        path.split('/').some(part => part.startsWith('.'))) return null;
    files.set(path, marker);
    for (let end = path.lastIndexOf('/'); end > 0; end = path.lastIndexOf('/', end - 1)) {
      const parent = path.slice(0, end);
      if (folders.has(parent)) break;
      folders.add(parent);
    }
  }
  return { files, folders, partial: status.partial || listing.truncated };
}

/** Route only explicit file-menu keys. Preserve typing, IME and editor shortcuts. */
export function fileActionsKey(event: Pick<KeyboardEvent, 'key' | 'ctrlKey' | 'altKey' | 'metaKey' | 'shiftKey'>): boolean {
  return !event.ctrlKey && !event.altKey && !event.metaKey && (
    (event.shiftKey && event.key === 'F10') || (!event.shiftKey && event.key === 'ContextMenu')
  );
}

export function fileActionKeys(mention: boolean, review: boolean, actions = true) {
  return {
    'aria-keyshortcuts': [mention && 'Shift+Enter', actions && 'Shift+F10'].filter(Boolean).join(' ') || undefined,
    'aria-description': [
      mention && 'Shift+Enter adds this file path to the prompt.',
      actions && (review ? 'Shift+F10 opens file actions to review this change.' : 'Shift+F10 opens file actions.'),
    ].filter(Boolean).join(' ') || undefined,
  };
}
