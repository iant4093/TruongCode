// Pure helpers behind the session row action menu and delete confirmation
// (T6.2). No DOM or Tauri required.
import { describe, expect, it } from 'vitest';
import {
  SESSION_ACTION_ITEMS,
  deleteConfirmCopy,
} from '../lib/sessionActions';

describe('SESSION_ACTION_ITEMS', () => {
  it('lists Rename, Fork session and Delete session… in a fixed order', () => {
    expect(SESSION_ACTION_ITEMS.map((item) => item.id)).toEqual(['rename', 'fork', 'delete']);
    expect(SESSION_ACTION_ITEMS.map((item) => item.label)).toEqual([
      'Rename',
      'Fork session',
      'Delete session…',
    ]);
    for (const item of SESSION_ACTION_ITEMS) {
      expect(item.description.trim().length).toBeGreaterThan(0);
    }
    // Only Delete is destructive; archive is intentionally not faked.
    expect(SESSION_ACTION_ITEMS.filter((item) => item.danger).map((item) => item.id)).toEqual([
      'delete',
    ]);
    expect(SESSION_ACTION_ITEMS.some((item) => /archive/i.test(item.label))).toBe(false);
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
