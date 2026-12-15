// Pure presentation helpers for the session row action menu (T6.2 + T20):
// grouped Rename / Fork / Pin / Archive / Copy / Save JSON / Delete items and
// the destructive-confirmation copy. No React/DOM/Tauri here so they stay
// unit-testable.

export type SessionActionId =
  | 'rename'
  | 'fork'
  | 'pin'
  | 'archive'
  | 'copy-id'
  | 'copy-title'
  | 'copy-project'
  | 'save-json'
  | 'delete';

export interface SessionActionItem {
  id: SessionActionId;
  label: string;
  description: string;
  /** Destructive items get the danger treatment in the row menu. */
  danger?: boolean;
}

export interface SessionMenuSection {
  id: 'manage' | 'copy' | 'export' | 'danger';
  /** Optional small uppercase group label above this section's items. */
  label?: string;
  items: SessionActionItem[];
}

export interface SessionMenuOptions {
  /** True when the row is currently pinned (toggles the Pin label). */
  pinned: boolean;
  /** True when the row is currently archived (toggles the Archive label). */
  archived: boolean;
  /**
   * Subagent child rows are nested under their parent: pinning/archiving them
   * makes no sense, so those two real actions are omitted (never faked).
   */
  isChild: boolean;
}

/**
 * Build the session menu's grouped items in fixed display order. All actions
 * are real: Pin/Archive update the local session UI overlay (persisted in
 * localStorage), Copy writes the clipboard, Save JSON opens the native save
 * dialog and writes the export through the Rust host, Delete opens the
 * existing confirmation.
 */
export function sessionMenuSections(options: SessionMenuOptions): SessionMenuSection[] {
  const manage: SessionActionItem[] = [
    {
      id: 'rename',
      label: 'Rename',
      description: 'New title',
    },
    {
      id: 'fork',
      label: 'Fork session',
      description: 'Copy thread and history',
    },
  ];
  if (!options.isChild) {
    manage.push(
      {
        id: 'pin',
        label: options.pinned ? 'Unpin from top' : 'Pin to top',
        description: options.pinned
          ? 'Back to newest-first'
          : 'Keep first in sidebar, Home and Search',
      },
      {
        id: 'archive',
        label: options.archived ? 'Unarchive session' : 'Archive session',
        description: options.archived
          ? 'Show in sidebar and recents'
          : 'Hide from sidebar, Home and Search. Nothing is deleted.',
      },
    );
  }
  return [
    { id: 'manage', items: manage },
    {
      id: 'copy',
      label: 'Copy',
      items: [
        {
          id: 'copy-id',
          label: 'Copy session ID',
          description: 'Copy full UUID',
        },
        {
          id: 'copy-title',
          label: 'Copy session title',
          description: 'Copy title',
        },
        {
          id: 'copy-project',
          label: 'Copy project path',
          description: 'Copy workspace path',
        },
      ],
    },
    {
      id: 'export',
      items: [
        {
          id: 'save-json',
          label: 'Save session JSON…',
          description: 'Save JSON to a file',
        },
      ],
    },
    {
      id: 'danger',
      items: [
        {
          id: 'delete',
          label: 'Delete session…',
          description: 'Delete after confirmation',
          danger: true,
        },
      ],
    },
  ];
}

export interface DeleteConfirmCopy {
  heading: string;
  description: string;
  footnote: string;
}

/**
 * Copy for the destructive delete confirmation: names the session, states the
 * irreversibility (messages + snapshots) and explains what happens next for an
 * active vs non-active target. `remainingCount` is the number of other
 * top-level threads left in the workspace.
 */
export function deleteConfirmCopy(
  title: string,
  isActive: boolean,
  remainingCount: number,
): DeleteConfirmCopy {
  const name = title.trim().length > 0 ? title.trim() : 'Untitled session';
  const count = Math.max(0, Math.trunc(remainingCount));
  let footnote: string;
  if (!isActive) {
    footnote = 'The current thread stays open.';
  } else if (count > 0) {
    footnote = `${count} other ${count === 1 ? 'thread remains' : 'threads remain'}; the newest opens.`;
  } else {
    footnote = 'No other threads remain.';
  }
  return {
    heading: 'Delete session?',
    description: `“${name}” and its messages and snapshots will be permanently deleted. This cannot be undone.`,
    footnote,
  };
}
