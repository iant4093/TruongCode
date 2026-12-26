import { describe, expect, it, vi } from 'vitest';
import { taskbarCounts, TaskbarAttention } from '../lib/taskbarAttention';
import type { SidebarActivity, WaitingOwners } from '../lib/tabActivity';

const all = { notifyAgent: true, notifyQuestions: true, notifyErrors: true, notifyPermissions: true };
const ui = { hidden: ['hidden'], muted: ['muted'], archived: ['archived'] };
const quiet = { foreground: 0, away: 0 };
const marks = new Map<string, SidebarActivity>([
  ['unread', 'unread'], ['error', 'failed'], ['hidden', 'unread'], ['archived', 'failed'],
  ['muted', 'failed'], ['deleted', 'failed'], ['running', 'unread'],
]);
const active = new Set(['running', 'secret', 'blocked', 'muted', 'moved']);
const owner = (sessionId: string) => ({ sessionId, workspace: '/work', createdAt: 11 });
const owners: WaitingOwners = new Map([
  ['p:a', owner('running')], ['q:b', owner('running')], ['p:c', owner('muted')],
  ['s:d', owner('secret')], ['q:e', owner('blocked')], ['p:f', null], ['q:g', owner('stopped')],
]);
const sources = [
  { key: 'p:a', sessionId: 'running' }, { key: 'q:b', sessionId: 'worker' },
  { key: 'p:c', sessionId: 'child' }, { key: 's:d', sessionId: 'secret' },
  { key: 'q:e', sessionId: 'hidden' }, { key: 'p:f', sessionId: 'moved' },
  { key: 'q:g', sessionId: 'stopped' },
];

describe('workbench attention', () => {
  it('checks both the source and primary owner, suppressing visible, muted, removed and private jobs', () => {
    expect(taskbarCounts(all, ui, ['deleted'], 'running', active, marks, owners, sources))
      .toEqual({ foreground: 2, away: 3 });
    expect(taskbarCounts(all, ui, undefined, 'running', active, undefined, owners, sources))
      .toEqual({ foreground: 0, away: 1 });
    expect(taskbarCounts(all, ui, undefined, null, new Set(), undefined, owners, sources)).toEqual(quiet);
  });

  it('respects each alert preference and counts a waiting session only once', () => {
    const read = (prefs: typeof all) => taskbarCounts(prefs, ui, ['deleted'], null, active, marks, owners, sources).away;
    expect(read({ ...all, notifyErrors: false })).toBe(2);
    expect(read({ ...all, notifyAgent: false })).toBe(2);
    expect(read({ ...all, notifyQuestions: false })).toBe(3);
    expect(read({ ...all, notifyPermissions: false })).toBe(3);
    expect(read({ notifyAgent: false, notifyErrors: false, notifyPermissions: false, notifyQuestions: false })).toBe(0);
  });

  it('bounds the count only after checking visibility', () => {
    const many = new Map<string, SidebarActivity>(Array.from({ length: 180 }, (_, i) => [String(i), 'failed']));
    expect(taskbarCounts(all, ui, [], '1', active, many)).toEqual({ foreground: 99, away: 99 });
  });

  it('coalesces delayed IPC and clears exactly once when focus and visibility change together', async () => {
    const sent: number[] = [];
    let done!: () => void;
    const first = new Promise<void>((resolve) => { done = resolve; });
    const state = new TaskbarAttention(async (value) => {
      sent.push(value);
      if (value === 1) await first;
    });
    state.set({ foreground: 0, away: 1 });
    state.focus(false);
    state.set({ foreground: 2, away: 3 });
    state.focus(true);
    state.set();
    expect(sent).toEqual([1]);
    done();
    await vi.waitFor(() => expect(sent).toEqual([1, 0]));
    state.focus(false);
    state.focus(true);
    expect(sent).toEqual([1, 0]);
  });

  it('accepts later updates after a missing taskbar without retrying in a loop', async () => {
    const publish = vi.fn(async (_count: number) => { throw new Error('unavailable'); });
    const state = new TaskbarAttention(publish);
    state.set({ foreground: 2, away: 3 });
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(publish).toHaveBeenCalledTimes(1);
    state.focus(false);
    expect(publish.mock.calls).toEqual([[2], [3]]);
  });
});
