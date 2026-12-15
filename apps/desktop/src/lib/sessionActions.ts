// Pure presentation helpers for the session row action menu (T6.2): the
// fixed Rename / Fork / Delete items and the destructive-confirmation copy.
// No React/DOM/Tauri here so they stay unit-testable.

export type SessionActionId = 'rename' | 'fork' | 'delete';

export interface SessionActionItem {
  id: SessionActionId;
  label: string;
  description: string;
  /** Destructive items get the danger treatment in the row menu. */
  danger?: boolean;
}

/** Fixed order of the sidebar session row menu (archive is intentionally absent). */
export const SESSION_ACTION_ITEMS: readonly SessionActionItem[] = [
  {
    id: 'rename',
    label: 'Rename',
    description: 'Give this thread a new title',
  },
  {
    id: 'fork',
    label: 'Fork session',
    description: 'Copy this thread and its history',
  },
  {
    id: 'delete',
    label: 'Delete session…',
    description: 'Delete after confirmation',
    danger: true,
  },
];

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
    footnote = 'The session you are viewing stays open.';
  } else if (count > 0) {
    footnote = `The newest remaining thread will open (${count} ${
      count === 1 ? 'thread' : 'threads'
    } left in this workspace).`;
  } else {
    footnote =
      'This is the last thread in this workspace — you will return to a fresh new-thread workbench.';
  }
  return {
    heading: 'Delete session?',
    description: `“${name}” will be permanently deleted, along with its messages and snapshots. This cannot be undone.`,
    footnote,
  };
}
