// Pure helpers behind the session row action menu and delete confirmation
// (T6.2, extended T20 with Pin/Archive/Copy/Save JSON). No DOM or Tauri required.
import { describe, expect, it } from 'vitest';
import {
  deleteConfirmCopy,
  sessionMenuSections,
  type SessionMenuOptions,
} from '../lib/sessionActions';

const TOP_LEVEL: SessionMenuOptions = { pinned: false, archived: false, isChild: false };
const flat = (options: SessionMenuOptions = TOP_LEVEL) =>
  sessionMenuSections(options).flatMap((section) => section.items);

describe('sessionMenuSections', () => {
  it('lists the full top-level menu in fixed groups with real actions only', () => {
    const sections = sessionMenuSections(TOP_LEVEL);
    expect(sections.map((section) => section.id)).toEqual(['manage', 'copy', 'export', 'danger']);
    expect(sections.find((section) => section.id === 'copy')?.label).toBe('Copy');
    expect(flat().map((item) => item.id)).toEqual([
      'rename',
      'fork',
      'pin',
      'archive',
      'copy-id',
      'copy-title',
      'copy-project',
      'save-json',
      'delete',
    ]);
    expect(flat().map((item) => item.label)).toEqual([
      'Rename',
      'Fork session',
      'Pin to top',
      'Archive session',
      'Copy session ID',
      'Copy session title',
      'Copy project path',
      'Save session JSON…',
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
    const labels = flat({ pinned: true, archived: false, isChild: false }).map((item) => item.label);
    expect(labels).toContain('Unpin from top');
    expect(labels).not.toContain('Pin to top');
    expect(labels).toContain('Archive session');
    const archivedLabels = flat({ pinned: false, archived: true, isChild: false }).map(
      (item) => item.label,
    );
    expect(archivedLabels).not.toContain('Archive session');
    expect(archivedLabels).toContain('Unarchive session');
    const both = flat({ pinned: true, archived: true, isChild: false }).map((item) => item.label);
    expect(both).toContain('Unpin from top');
    expect(both).toContain('Unarchive session');
  });

  it('omits Pin/Archive for subagent child rows but keeps Copy/Save JSON/Delete', () => {
    const ids = flat({ pinned: false, archived: false, isChild: true }).map((item) => item.id);
    expect(ids).toEqual([
      'rename',
      'fork',
      'copy-id',
      'copy-title',
      'copy-project',
      'save-json',
      'delete',
    ]);
    expect(ids).not.toContain('pin');
    expect(ids).not.toContain('archive');
  });

  it('accurately describes clipboard, path, JSON-file and archive behavior', () => {
    const byId = Object.fromEntries(flat().map((item) => [item.id, item]));
    expect(byId['copy-id']?.description).toContain('UUID');
    expect(byId['copy-id']?.description).toContain('clipboard');
    expect(byId['copy-title']?.description).toContain('clipboard');
    expect(byId['copy-project']?.description).toContain('workspace path');
    expect(byId['copy-project']?.description).not.toContain('project ID');
    expect(byId['save-json']?.description).toMatch(/file/i);
    expect(byId['save-json']?.label).toBe('Save session JSON…');
    expect(byId.archive?.description).toContain('nothing is deleted');
    expect(byId.archive?.description).toContain('Hide');
    expect(flat({ pinned: false, archived: true, isChild: false })[3]?.description).toContain(
      'Show this thread',
    );
  });
});

describe('deleteConfirmCopy', () => {
  it('names the session and warns that messages and snapshots cannot be recovered', () => {
    const copy = deleteConfirmCopy('Harden the AgentRunner step counter', false, 3);
    expect(copy.heading).toBe('Delete session?');
    expect(copy.description).toContain('“Harden the AgentRunner step counter”');
    expect(copy.description).toContain('messages and snapshots');
    expect(copy.description).toContain('cannot be undone');
    expect(copy.footnote).toBe('The session you are viewing stays open.');
  });

  it('explains the fallback when deleting the active thread and others remain', () => {
    expect(deleteConfirmCopy('Active thread', true, 2).footnote).toBe(
      'The newest remaining thread will open (2 threads left in this workspace).',
    );
    expect(deleteConfirmCopy('Active thread', true, 1).footnote).toBe(
      'The newest remaining thread will open (1 thread left in this workspace).',
    );
  });

  it('explains the clean new-thread fallback when deleting the last thread', () => {
    const copy = deleteConfirmCopy('Last thread', true, 0);
    expect(copy.footnote).toContain('last thread in this workspace');
    expect(copy.footnote).toContain('fresh new-thread workbench');
  });

  it('falls back to Untitled session for an empty title and clamps negative counts', () => {
    const copy = deleteConfirmCopy('   ', true, -4);
    expect(copy.description).toContain('“Untitled session”');
    expect(copy.footnote).toContain('last thread');
  });
});
