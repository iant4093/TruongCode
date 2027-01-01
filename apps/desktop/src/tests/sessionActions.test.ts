// Pure helpers behind the session row action menu and delete confirmation
// (T6.2, extended T20 with Pin/Archive/Copy/Save JSON and T31 with Mark
// unread / Mute / Hide + undoable-delete copy). No DOM or Tauri required.
import { describe, expect, it } from 'vitest';
import { DELETE_UNDO_MS, DELETE_UNDO_SECONDS } from '../lib/pendingDelete';
import {
  CROSS_PROJECT_MENU_NOTE,
  deleteConfirmCopy,
  sessionCopyTitle,
  sessionMenuSections,
  type SessionMenuOptions,
} from '../lib/sessionActions';

const TOP_LEVEL: SessionMenuOptions = {
  pinned: false,
  archived: false,
  unread: false,
  muted: false,
  hidden: false,
  isChild: false,
};
const flat = (options: SessionMenuOptions = TOP_LEVEL) =>
  sessionMenuSections(options).flatMap((section) => section.items);

describe('saved session titles for copying', () => {
  const stamp = '2025-02-03T14:15:16.037Z';
  const created = Date.parse(stamp);
  it('uses the trusted full name and never a display fallback', () => {
    for (const value of [undefined, '', '  ', 'A\nB', '\u2068hidden', 'x'.repeat(121)]) {
      expect(sessionCopyTitle(value, created, false)).toBeNull();
    }
    expect(sessionCopyTitle('Untitled', created, false)).toBe('Untitled');
    expect(sessionCopyTitle('  前端  work  ', created, false)).toBe('前端  work');
    expect(sessionCopyTitle('🔎'.repeat(120), created, true)).toBe('🔎'.repeat(120));
  });

  it.each([false, true])('recognizes a historical label only on its exact owner, child=%s', child => {
    const generated = (child ? 'Child session - ' : 'New session - ') + stamp;
    expect(sessionCopyTitle(generated, created, child)).toBeNull();
    expect(sessionCopyTitle(generated, created + 1, child)).toBe(generated);
    expect(sessionCopyTitle(generated, created, !child)).toBe(generated);
    expect(sessionCopyTitle(generated, Number.MAX_SAFE_INTEGER, child)).toBe(generated);
    for (const name of [generated + ' notes', generated.slice(0, -5) + 'Z', generated.replace('-02-', '-14-')]) {
      expect(sessionCopyTitle(name, created, child)).toBe(name);
    }
  });

  it('keeps every other action in its original position', () => {
    const actions = flat({ ...TOP_LEVEL, canCopyTitle: true });
    expect(flat({ ...TOP_LEVEL, canCopyTitle: false })).toEqual(actions.filter(item => item.id !== 'copy-title'));
  });
});

describe('sessionMenuSections', () => {
  it('disables Fork for the running or stopping row, including a worker and another project', () => {
    const fork = (opts: Partial<SessionMenuOptions>) =>
      flat({ ...TOP_LEVEL, ...opts }).find(row => row.id === 'fork');
    for (const row of [{}, { isChild: true }, { crossProject: true }]) {
      expect(fork(row)?.disabled).toBeUndefined();
      for (const stopping of [false, true]) {
        expect(fork({ ...row, running: true, stopping })).toMatchObject({
          disabled: true, hint: 'Stop the turn before forking',
        });
      }
    }
  });

  it('only offers OpenCode JSON for an eligible active primary chat', () => {
    const item = (data: Partial<SessionMenuOptions> = {}) =>
      flat({ ...TOP_LEVEL, openCodeExport: {}, ...data }).find(entry => entry.id === 'save-opencode');
    expect(item()).toMatchObject({ label: 'Save OpenCode JSON…', disabled: false });
    expect(item({ running: true })).toMatchObject({ disabled: true, hint: 'Wait for the turn to finish' });
    expect(item({ openCodeExport: { blocked: 'Hold' } })).toMatchObject({ disabled: true, hint: 'Hold' });
    for (const blocked of ['crossProject', 'isChild', 'hidden', 'archived']) {
      expect(item({ [blocked]: true })).toBeUndefined();
    }
  });

  it('lists the full top-level menu in fixed groups with real actions only', () => {
    const sections = sessionMenuSections(TOP_LEVEL);
    expect(sections.map((section) => section.id)).toEqual([
      'manage',
      'organize',
      'copy',
      'export',
      'danger',
    ]);
    expect(sections.find((section) => section.id === 'copy')?.label).toBe('Copy');
    expect(sections.find((section) => section.id === 'organize')?.label).toBeUndefined();
    expect(flat().map((item) => item.id)).toEqual([
      'rename',
      'fork',
      'move',
      'pin',
      'archive',
      'unread',
      'mute',
      'hide',
      'copy-id',
      'copy-title',
      'copy-project',
      'copy-summary',
      'save-json',
      'save-markdown',
      'import-json',
      'delete',
    ]);
    expect(flat().map((item) => item.label)).toEqual([
      'Rename',
      'Fork session',
      'Move to workspace…',
      'Pin to top',
      'Archive session',
      'Mark as unread',
      'Mute',
      'Hide',
      'Copy session ID',
      'Copy session title',
      'Copy project path',
      'Copy sanitized summary',
      'Save session JSON…',
      'Save session Markdown…',
      'Import session JSON…',
      'Delete session…',
    ]);
    for (const item of flat()) {
      expect(item.description.trim().length, item.id).toBeGreaterThan(0);
    }
    // Only Delete is destructive; Delete stays the final row.
    expect(flat().filter((item) => item.danger).map((item) => item.id)).toEqual(['delete']);
    expect(flat()[flat().length - 1]?.id).toBe('delete');
  });

  it('flips the Pin and Archive labels for already-pinned / archived rows', () => {
    const labels = flat({ ...TOP_LEVEL, pinned: true }).map((item) => item.label);
    expect(labels).toContain('Unpin from top');
    expect(labels).not.toContain('Pin to top');
    expect(labels).toContain('Archive session');
    const archivedLabels = flat({ ...TOP_LEVEL, archived: true }).map((item) => item.label);
    expect(archivedLabels).not.toContain('Archive session');
    expect(archivedLabels).toContain('Unarchive session');
    const both = flat({ ...TOP_LEVEL, pinned: true, archived: true }).map((item) => item.label);
    expect(both).toContain('Unpin from top');
    expect(both).toContain('Unarchive session');
  });

  it('flips Mark as unread / Mute / Hide labels for rows already in that state (T31)', () => {
    const labels = flat({ ...TOP_LEVEL, unread: true, muted: true, hidden: true }).map(
      (item) => item.label,
    );
    expect(labels).toContain('Mark as read');
    expect(labels).not.toContain('Mark as unread');
    expect(labels).toContain('Unmute');
    expect(labels).not.toContain('Mute');
    expect(labels).toContain('Unhide');
    expect(labels).not.toContain('Hide');
    // Default labels are the "turn it on" verbs.
    const defaults = flat().map((item) => item.label);
    expect(defaults).toContain('Mark as unread');
    expect(defaults).toContain('Mute');
    expect(defaults).toContain('Hide');
  });

  it('omits Pin/Archive and the T31 organize actions for subagent child rows', () => {
    const ids = flat({ ...TOP_LEVEL, isChild: true }).map((item) => item.id);
    expect(ids).toEqual([
      'rename',
      'fork',
      'copy-id',
      'copy-title',
      'copy-project',
      'copy-summary',
      'save-json',
      'save-markdown',
      'import-json',
      'delete',
    ]);
    expect(ids).not.toContain('pin');
    expect(ids).not.toContain('archive');
    expect(ids).not.toContain('unread');
    expect(ids).not.toContain('mute');
    expect(ids).not.toContain('hide');
    expect(sessionMenuSections({ ...TOP_LEVEL, isChild: true }).map((s) => s.id)).toEqual([
      'manage',
      'copy',
      'export',
      'danger',
    ]);
  });

  it('accurately describes clipboard, path, JSON-file, archive, unread, mute and hide behavior', () => {
    const byId = Object.fromEntries(flat().map((item) => [item.id, item]));
    expect(byId['copy-id']?.description).toContain('UUID');
    expect(byId['copy-id']?.description).toBe('Copy full UUID');
    expect(byId['copy-title']?.description).toBe('Copy title');
    expect(byId['copy-project']?.description).toContain('workspace path');
    expect(byId['copy-project']?.description).not.toContain('project ID');
    expect(byId['save-json']?.description).toMatch(/file/i);
    expect(byId['save-json']?.label).toBe('Save session JSON…');
    expect(byId['save-markdown']?.description).toContain('without tool output or reasoning');
    expect(byId['import-json']?.description).toContain('new thread');
    expect(byId['import-json']?.label).toBe('Import session JSON…');
    expect(byId.archive?.description).toMatch(/nothing is deleted/i);
    expect(byId.archive?.description).toContain('Hide');
    expect(
      flat({ ...TOP_LEVEL, archived: true }).find((item) => item.id === 'archive')?.description,
    ).toContain('Show in sidebar');
    // T31 organize actions: each description states the real local effect.
    expect(byId.unread?.description).toBe('Show an unread dot');
    expect(flat({ ...TOP_LEVEL, unread: true }).find((item) => item.id === 'unread')?.description).toBe(
      'Clear the unread mark',
    );
    expect(byId.mute?.description).toMatch(/no notifications or sounds/i);
    expect(byId.mute?.description).toContain('this session');
    expect(flat({ ...TOP_LEVEL, muted: true }).find((item) => item.id === 'mute')?.description).toMatch(
      /notify for this session again/i,
    );
    expect(byId.hide?.description).toMatch(/nothing is deleted/i);
    expect(byId.hide?.description).toContain('Remove from sidebar, Home and Search');
    expect(flat({ ...TOP_LEVEL, hidden: true }).find((item) => item.id === 'hide')?.description).toContain(
      'Show in sidebar, Home and Search again',
    );
  });

  it('adds Open session first for cross-project rows (T62) and keeps overlay + open-first actions', () => {
    const cross = flat({ ...TOP_LEVEL, crossProject: true });
    expect(cross.map((item) => item.id)).toEqual([
      'open',
      'rename',
      'fork',
      'move',
      'pin',
      'archive',
      'unread',
      'mute',
      'hide',
      'copy-id',
      'copy-title',
      'copy-project',
      'save-json',
      'save-markdown',
      'import-json',
      'delete',
    ]);
    const open = cross[0]!;
    expect(open.label).toBe('Open session');
    expect(open.description).toMatch(/switch to this session.s project/i);
    expect(open.description).toMatch(/open the thread/i);
    // Local overlay + copy actions plus the open-first backend actions stay
    // available; only Delete is destructive and remains last.
    for (const id of ['pin', 'archive', 'unread', 'mute', 'hide', 'copy-id', 'copy-title', 'copy-project']) {
      expect(cross.some((item) => item.id === id), id).toBe(true);
    }
    expect(cross.filter((item) => item.danger).map((item) => item.id)).toEqual(['delete']);
    expect(cross[cross.length - 1]?.id).toBe('delete');
    // Default (same-workspace board) menus do not gain an Open item.
    expect(flat().some((item) => item.id === 'open')).toBe(false);
  });

  it('omits top-level-only actions for cross-project subagent children but keeps Open first', () => {
    const ids = flat({ ...TOP_LEVEL, isChild: true, crossProject: true }).map((item) => item.id);
    expect(ids).toEqual([
      'open',
      'rename',
      'fork',
      'copy-id',
      'copy-title',
      'copy-project',
      'save-json',
      'save-markdown',
      'import-json',
      'delete',
    ]);
    expect(ids).not.toContain('pin');
    expect(ids).not.toContain('archive');
    expect(ids).not.toContain('unread');
    expect(ids).not.toContain('mute');
    expect(ids).not.toContain('hide');
  });

  it('states the open-first policy for backend actions on cross-project rows', () => {
    expect(CROSS_PROJECT_MENU_NOTE).toContain('Rename, fork, export and delete');
    expect(CROSS_PROJECT_MENU_NOTE).toContain('open this session’s project first');
    // Archive/unread/mute/hide are local overlays by id; the note must not
    // imply they switch projects.
    expect(CROSS_PROJECT_MENU_NOTE).not.toContain('archive');
  });
});

describe('deleteConfirmCopy', () => {
  it('names the session, states what is deleted and advertises the 8 s undo window', () => {
    const copy = deleteConfirmCopy('Harden the AgentRunner step counter', false, 3);
    expect(copy.heading).toBe('Delete session?');
    expect(copy.description).toContain('“Harden the AgentRunner step counter”');
    expect(copy.description).toContain('messages and snapshots');
    expect(copy.description).toContain('will be deleted');
    expect(copy.description).toContain('Undo for 8 seconds.');
    // T31: deletion is undoable for the undo window — copy must not claim it is
    // permanent or impossible to undo.
    expect(copy.description).not.toMatch(/permanent/i);
    expect(copy.description).not.toMatch(/cannot be undone/i);
    expect(copy.footnote).toBe('The current thread stays open.');
    expect(DELETE_UNDO_MS).toBe(8000);
    expect(DELETE_UNDO_SECONDS).toBe(8);
    expect(DELETE_UNDO_SECONDS * 1000).toBe(DELETE_UNDO_MS);
  });

  it('explains the fallback when deleting the active thread and others remain', () => {
    expect(deleteConfirmCopy('Active thread', true, 2).footnote).toBe(
      '2 other threads remain; the newest opens.',
    );
    expect(deleteConfirmCopy('Active thread', true, 1).footnote).toBe(
      '1 other thread remains; the newest opens.',
    );
  });

  it('explains the clean new-thread fallback when deleting the last thread', () => {
    const copy = deleteConfirmCopy('Last thread', true, 0);
    expect(copy.footnote).toBe('No other threads remain.');
  });

  it('falls back to Untitled session for an empty title and clamps negative counts', () => {
    const copy = deleteConfirmCopy('   ', true, -4);
    expect(copy.description).toContain('“Untitled session”');
    expect(copy.footnote).toBe('No other threads remain.');
  });
});

describe('sessionMenuSections — T78 background Stop', () => {
  it('adds Stop turn at the top of a running row only', () => {
    expect(flat().map((item) => item.id)).not.toContain('stop');
    const running = flat({ ...TOP_LEVEL, running: true });
    expect(running[0]).toMatchObject({
      id: 'stop',
      label: 'Stop turn',
    });
    expect(running[0]!.description).toContain('Other sessions keep running');
    expect(running[0]!.danger).toBeUndefined();
    expect(running.map((item) => item.id)).toContain('rename');
  });

  it('flips the Stop label while a targeted Stop is in flight', () => {
    const stopping = flat({ ...TOP_LEVEL, running: true, stopping: true });
    expect(stopping[0]).toMatchObject({ id: 'stop', label: 'Stopping…' });
    expect(stopping[0]!.description).toContain('other sessions keep running');
  });

  it('offers Stop for running child rows and cross-project rows without project switching', () => {
    const child = flat({ ...TOP_LEVEL, isChild: true, running: true });
    expect(child[0]?.id).toBe('stop');
    const cross = flat({ ...TOP_LEVEL, crossProject: true, running: true });
    expect(cross.map((item) => item.id).slice(0, 2)).toEqual(['stop', 'open']);
    // The cross-project note explains that Stop and Move work directly.
    expect(CROSS_PROJECT_MENU_NOTE).toContain('Stop turn and Move work directly');
  });
});

describe('sessionMenuSections — T89 move to workspace/worktree', () => {
  it('offers Move to workspace… for top-level rows, enabled when idle', () => {
    const idle = flat();
    const move = idle.find((item) => item.id === 'move');
    expect(move).toMatchObject({
      label: 'Move to workspace…',
      description: 'Move this session to another project or worktree',
    });
    expect(move?.disabled).toBeUndefined();
    expect(move?.hint).toBeUndefined();
    // It sits in the manage group right after Fork, before the organize actions.
    expect(idle.findIndex((item) => item.id === 'move')).toBe(
      idle.findIndex((item) => item.id === 'fork') + 1,
    );
    expect(move?.danger).toBeUndefined();
  });

  it('disables Move with the Stop-the-turn hint while the row is running', () => {
    const running = flat({ ...TOP_LEVEL, running: true });
    const move = running.find((item) => item.id === 'move');
    expect(move).toMatchObject({
      label: 'Move to workspace…',
      disabled: true,
      hint: 'Stop the turn before moving',
      description: 'Stop the turn before moving',
    });
    // A stopping row is still running: the item stays disabled with the hint.
    const stopping = flat({ ...TOP_LEVEL, running: true, stopping: true }).find(
      (item) => item.id === 'move',
    );
    expect(stopping?.disabled).toBe(true);
    expect(stopping?.hint).toBe('Stop the turn before moving');
  });

  it('keeps Move for cross-project rows (the host handles any session id) but omits it for children', () => {
    const cross = flat({ ...TOP_LEVEL, crossProject: true });
    const move = cross.find((item) => item.id === 'move');
    expect(move?.disabled).toBeUndefined();
    expect(move?.description).toContain('another project or worktree');
    const child = flat({ ...TOP_LEVEL, isChild: true });
    expect(child.some((item) => item.id === 'move')).toBe(false);
    const crossRunning = flat({ ...TOP_LEVEL, crossProject: true, running: true });
    expect(crossRunning.find((item) => item.id === 'move')?.disabled).toBe(true);
  });
});
