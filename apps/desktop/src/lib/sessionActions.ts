// Pure presentation helpers for the session row action menu (T6.2, T20, T31):
// grouped Rename / Fork / Pin / Archive / Mark unread / Mute / Hide / Copy /
// Save JSON / Delete items and the delete-confirmation copy. No React/DOM/Tauri
// here so they stay unit-testable.

import { DELETE_UNDO_SECONDS } from './pendingDelete';
import { copyableSessionTitle } from './sessionMentions';

/** Display labels can stand in for a missing name. A date in a real title
 * is ordinary unless both the historical prefix and creation stamp agree. */
export function sessionCopyTitle(raw: unknown, createdAt: number, child: boolean): string | null {
  const title = copyableSessionTitle(raw);
  const prefix = child ? 'Child session - ' : 'New session - ';
  if (title?.startsWith(prefix) && Number.isSafeInteger(createdAt)) {
    const stamp = new Date(createdAt).toJSON();
    if (stamp?.length === 24 && title === prefix + stamp) return null;
  }
  return title;
}

export type SessionActionId =
  | 'open'
  | 'background-tab'
  | 'chat-window'
  | 'stop'
  | 'rename'
  | 'fork'
  | 'move'
  | 'pin'
  | 'pin-folder'
  | 'pin-up'
  | 'pin-down'
  | 'pin-newest'
  | 'section'
  | 'archive'
  | 'unread'
  | 'mute'
  | 'hide'
  | 'copy-id'
  | 'copy-title'
  | 'copy-project'
  | 'copy-summary'
  | 'save-json'
  | 'save-markdown'
  | 'save-opencode'
  | 'import-json'
  | 'delete';

export interface SessionActionItem {
  id: SessionActionId;
  label: string;
  description: string;
  /** Destructive items get the danger treatment in the row menu. */
  danger?: boolean;
  /**
   * T89: rendered disabled (not clickable, skipped by keyboard navigation).
   * Used by Move to workspace… for a running session.
   */
  disabled?: boolean;
  /** T89: short visible hint under a disabled item (e.g. Stop the turn before moving). */
  hint?: string;
}

export interface SessionMenuSection {
  id: 'manage' | 'organize' | 'copy' | 'export' | 'danger';
  /** Optional small uppercase group label above this section's items. */
  label?: string;
  items: SessionActionItem[];
}

export interface SessionMenuOptions {
  canCopyTitle?: boolean;
  sectionLabel?: string;
  pinFolder?: boolean;
  pinMove?: { index: number; count: number; custom: boolean };
  chatWindow?: { blocked?: string };
  openCodeExport?: { blocked?: string };
  /** True when the row is currently pinned (toggles the Pin label). */
  pinned: boolean;
  /** True when the row is currently archived (toggles the Archive label). */
  archived: boolean;
  /** True when the session carries a manual/auto unread mark (T31). */
  unread: boolean;
  /** True when the session is muted (T31): label flips to Unmute. */
  muted: boolean;
  /** True when the session is hidden (T31): label flips to Unhide. */
  hidden: boolean;
  /**
   * Subagent child rows are nested under their parent: pinning/archiving and
   * unread/mute/hide are for top-level threads, so those real actions are
   * omitted for children (never faked).
   */
  isChild: boolean;
  /**
   * T62: the row belongs to another project (visible in the All-projects
   * sidebar / Home / Search, not in the active workspace's board). The menu
   * then offers `Open session` first and explains the open-first policy:
   * local overlay actions (pin/archive/unread/mute/hide, copy) act on the row
   * id directly, while backend actions (rename/fork/export/delete) switch to
   * that session's project first via `open_session_anywhere` — never against
   * the active workspace.
   */
  crossProject?: boolean;
  backgroundTab?: boolean;
  /** T78: the session owns a running/starting turn, so the menu offers Stop. */
  running?: boolean;
  /** T78: a targeted Stop was requested and the turn is still winding down. */
  stopping?: boolean;
}

/** Quiet hint shown at the top of a cross-project row's action menu (T62). */
export const CROSS_PROJECT_MENU_NOTE =
  'Rename, fork, export and delete open this session’s project first. Stop turn and Move work directly.';

/** T89: visible hint on the disabled Move item of a running session. */
export const MOVE_RUNNING_HINT = 'Stop the turn before moving';

/**
 * Build the session menu's grouped items in fixed display order. All actions
 * are real: Pin/Archive update the local session UI overlay (persisted in
 * localStorage), Copy writes the clipboard, Save JSON opens the native save
 * dialog and writes the export through the Rust host, Delete opens the
 * existing confirmation.
 */
export function sessionMenuSections(options: SessionMenuOptions): SessionMenuSection[] {
  const manage: SessionActionItem[] = [
    // T78: background Stop targets the row's running turn by session id — it
    // never opens/switches the project and never cancels other sessions.
    ...(options.running === true
      ? [
          {
            id: 'stop' as const,
            label: options.stopping === true ? 'Stopping…' : 'Stop turn',
            description:
              options.stopping === true
                ? 'Waiting for this session’s turn to stop; other sessions keep running'
                : 'Stop this session’s running turn. Other sessions keep running.',
          },
        ]
      : []),
    ...(options.crossProject === true
      ? [
          {
            id: 'open' as const,
            label: 'Open session',
            description: 'Switch to this session’s project and open the thread',
          },
        ]
      : []),
    ...(options.backgroundTab && !options.isChild && !options.archived && !options.hidden
      ? [{
          id: 'background-tab' as const,
          label: 'Open in background tab',
          description: 'Keep this page open',
        }]
      : []),
    ...(options.chatWindow && !options.crossProject && !options.isChild && !options.archived && !options.hidden
      ? [{
          id: 'chat-window' as const,
          label: 'Open chat in a new window',
          description: 'Follow a read-only transcript',
          disabled: !!options.chatWindow.blocked,
          hint: options.chatWindow.blocked,
        }]
      : []),
    {
      id: 'rename',
      label: 'Rename',
      description: 'New title',
      ...(options.isChild ? { disabled: true, hint: 'Worker transcripts are view-only' } : {}),
    },
    {
      id: 'fork',
      label: 'Fork session',
      description: 'Copy thread and history',
      ...(options.running ? { disabled: true, hint: 'Stop the turn before forking' } : {}),
    },
    // T89: top-level threads only — moving a root cascades its subagent
    // children, so child rows keep their transcript anchored to the parent.
    ...(options.isChild
      ? []
      : [
          {
            id: 'move' as const,
            label: 'Move to workspace…',
            description:
              options.running === true
                ? MOVE_RUNNING_HINT
                : 'Move this session to another project or worktree',
            ...(options.running === true
              ? { disabled: true, hint: MOVE_RUNNING_HINT }
              : {}),
          },
        ]),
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
  // T31: local state actions taken from OpenCode's session menu (Mark as
  // unread/read, Mute/Unmute, Hide/Unhide). Top-level threads only: children
  // are not listed in Recent/Home/Search and are not notified on their own.
  const move = options.pinned && !options.crossProject && !options.archived && !options.hidden && options.pinMove;
  const organize: SessionActionItem[] = options.isChild
    ? []
    : [
        ...(options.pinFolder && options.pinned && !options.crossProject && !options.archived && !options.hidden ? [{
          id: 'pin-folder' as const, label: 'Organize pin…',
          description: 'Choose a pin folder in this project',
        }] : []),
        ...(move && move.count > 1 ? [
          { id: 'pin-up' as const, label: 'Move pin up', description: 'Move above the previous pin',
            disabled: move.index === 0 },
          { id: 'pin-down' as const, label: 'Move pin down', description: 'Move below the next pin',
            disabled: move.index === move.count - 1 },
          ...(move.custom ? [{ id: 'pin-newest' as const, label: 'Newest pins first',
            description: 'Restore newest-first order for these pins' }] : []),
        ] : []),
        ...(options.sectionLabel && !options.pinned ? [{
          id: 'section' as const, label: options.sectionLabel,
          description: 'Organize related chats in this workspace',
        }] : []),
        {
          id: 'unread',
          label: options.unread ? 'Mark as read' : 'Mark as unread',
          description: options.unread ? 'Clear the unread mark' : 'Show an unread dot',
        },
        {
          id: 'mute',
          label: options.muted ? 'Unmute' : 'Mute',
          description: options.muted
            ? 'Notify for this session again'
            : 'No notifications or sounds for this session',
        },
        {
          id: 'hide',
          label: options.hidden ? 'Unhide' : 'Hide',
          description: options.hidden
            ? 'Show in sidebar, Home and Search again'
            : 'Remove from sidebar, Home and Search. Nothing is deleted.',
        },
      ];
  return [
    { id: 'manage', items: manage },
    ...(organize.length > 0 ? [{ id: 'organize' as const, items: organize }] : []),
    {
      id: 'copy',
      label: 'Copy',
      items: [
        {
          id: 'copy-id',
          label: 'Copy session ID',
          description: 'Copy full UUID',
        },
        ...(options.canCopyTitle === false ? [] : [{
          id: 'copy-title' as const,
          label: 'Copy session title',
          description: 'Copy title',
        }]),
        {
          id: 'copy-project',
          label: 'Copy project path',
          description: 'Copy workspace path',
        },
        ...(options.crossProject
          ? []
          : [{
              id: 'copy-summary' as const,
              label: 'Copy sanitized summary',
              description: 'Copy JSON with mode, message count, roles and part types only',
            }]),
      ],
    },
    {
      id: 'export',
      items: [
        {
          id: 'save-json',
          label: 'Save session JSON…',
          description: 'Save JSON to a file including recordings',
        },
        {
          id: 'save-markdown',
          label: 'Save session Markdown…',
          description: 'Save prompts and replies without tool output or reasoning',
        },
        ...(options.openCodeExport && !options.crossProject && !options.isChild && !options.archived && !options.hidden
          ? [{
              id: 'save-opencode' as const,
              label: 'Save OpenCode JSON…',
              description: 'Choose saved chat text or redacted placeholders',
              disabled: !!options.openCodeExport.blocked || !!options.running,
              hint: options.running ? 'Wait for the turn to finish' : options.openCodeExport.blocked,
            }] : []),
        {
          id: 'import-json',
          label: 'Import session JSON…',
          description: 'Import an export as a new thread',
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
 * Copy for the destructive delete confirmation: names the session, states what
 * goes (messages + snapshots), says the 8-second undo window is available, and
 * explains what happens next for an active vs non-active target.
 * `remainingCount` is the number of other top-level threads left in the
 * workspace. Nothing is sent to the backend until the undo window closes.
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
    description: `“${name}” and its messages and snapshots will be deleted. Undo for ${DELETE_UNDO_SECONDS} seconds.`,
    footnote,
  };
}
