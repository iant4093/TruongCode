import { afterEach, describe, expect, it, vi } from 'vitest';
import { CLOSED_TAB_AGE, closedWorkspaceId } from '../lib/closedTabHistory';
import { closedSearchRows } from '../lib/closedTabs';
import { loadPreferences, parsePreferences, savePreferences } from '../lib/preferences';
import {
  MAX_SNOOZED, parseSnoozes, reconcileSnoozes, retainSnooze, sameSnoozeTarget, snoozeTarget,
  finishReply, snoozeUntil, verifySnoozeOwners, watchReplies, type ReplySnooze, type SnoozedTab,
} from '../lib/tabSnooze';
import { HARD_MAX_OPEN_TABS, type OpenTab } from '../lib/tabs';
import { NOW, SESSION_ID, SESSION_ID_2, session } from './fixtures';

const primary = session();
const other = session({ id: SESSION_ID_2 });
const workspace = '/work/private';
const first = { sessionId: SESSION_ID, id: 'tab:' + SESSION_ID };
const second = { sessionId: SESSION_ID_2, id: 'tab:' + SESSION_ID_2 };
const digest = '1'.repeat(64);
const awake = snoozeUntil(30, NOW);
const away: SnoozedTab = {
  ...second, closedAt: NOW, createdAt: other.created_at, wakeAt: awake, index: 0, workspaceId: digest,
};
const duplicate = { ...away, id: second.id + '~2', wakeAt: awake + 1 };
const owners = new Map([[other.id, { workspace, createdAt: other.created_at, workspaceId: digest }]]);
const scope = (openTabs: OpenTab[] = [first], snoozedTabs = [away, duplicate]) => ({
  preferences: { openTabs, activeTabId: first.id, snoozedTabs },
  board: { activeSession: primary, sessions: [primary, other], workspacePath: workspace },
  overview: null, pendingDelete: null, sessionUi: { archived: [], hidden: [] }, emptySessionIds: [],
});

afterEach(() => vi.restoreAllMocks());

describe('foreground tab snoozes', () => {
  it('requires the original timer object and continuously verified workspace and run', () => {
    const initial: ReplySnooze[] = [{ tab: away, workspace, state: 'running' }];
    const waiting = new Set<string>();
    const running = [other.id];
    expect(watchReplies(scope(), initial, running, waiting, NOW)).toBe(initial);
    expect(finishReply(initial, primary.id, workspace)).toBe(initial);
    expect(finishReply(initial, other.id, '/work/new')).toBe(initial);
    expect(watchReplies(scope([first], [{ ...away }]), initial, running, waiting, NOW)).toEqual([]);
    expect(watchReplies(scope(), initial, [], waiting, NOW)).toEqual([]);
    const s = scope();
    s.board.workspacePath = '/work/new';
    expect(watchReplies(s, initial, running, waiting, NOW)).toEqual([]);
    const ready = finishReply(initial, other.id, workspace);
    expect(watchReplies(scope(), ready, [], waiting, NOW)).toBe(ready);
    expect(ready[0].state).toBe('ready');
    expect(finishReply(ready, other.id, workspace)).toBe(ready);
    expect(reconcileSnoozes(scope(), owners, NOW).snoozedTabs).toEqual([away, duplicate]);
  });

  it('gives the first free slot to input without waking even an overdue duplicate or evicting a view', () => {
    const watch: ReplySnooze[] = [{ tab: duplicate, workspace, state: 'running' }];
    const full = Array.from({ length: HARD_MAX_OPEN_TABS }, (_, i) => ({ ...first, id: first.id + '~' + (i + 1) }));
    const active = [other.id];
    expect(watchReplies(scope(), watch, active, new Set([primary.id]), NOW)).toBe(watch);
    const rows = watchReplies(scope(full), watch, active, new Set(active), NOW);
    expect(rows[0].state).toBe('input');
    const input = new Set(rows.map(row => row.tab));
    expect(reconcileSnoozes(scope(full), owners, awake, undefined, input, true)).toEqual({
      openTabs: full, snoozedTabs: [away, duplicate],
    });
    const next = reconcileSnoozes(scope(full.slice(1)), owners, awake, undefined, input, true);
    expect(next.openTabs.at(-1)?.id).toBe(duplicate.id);
    expect(next.snoozedTabs).toEqual([away]);
    expect(watchReplies(scope(), rows, active, new Set(), NOW)[0].state).toBe('ready');
  });

  it('uses elapsed minutes or the next calendar morning at local 9, including offset changes', () => {
    for (const duration of [30, 60, 180] as const) {
      expect(snoozeUntil(duration, NOW)).toBe(NOW + duration * 60_000);
    }
    for (const date of [new Date(2026, 2, 7, 23, 33), new Date(2026, 9, 31, 8, 59), new Date(2026, 11, 31)]) {
      const expected = new Date(date.getFullYear(), date.getMonth(), date.getDate() + 1, 9);
      expect(snoozeUntil('tomorrow', date.getTime())).toBe(expected.getTime());
    }
  });

  it('requires explicit opt-in, bounds age and size, strips payloads and rejects forged identities', () => {
    vi.spyOn(Date, 'now').mockReturnValue(NOW);
    for (const snoozeTabs of [false, undefined, 'true', 1]) {
      expect(parsePreferences({ snoozeTabs, snoozedTabs: [away] }).snoozedTabs).toEqual([]);
    }
    const value = { ...away, title: 'Sensitive', workspace, prompt: 'Private' };
    expect(parseSnoozes([duplicate, value, value], [], NOW)).toEqual([away, duplicate]);
    expect(parseSnoozes([away, duplicate], [second], NOW)).toEqual([duplicate]);
    expect(parseSnoozes([away], [], NOW + CLOSED_TAB_AGE + 1)).toEqual([]);
    expect(parseSnoozes(Array(MAX_SNOOZED + 1).fill(away), [], NOW)).toEqual([]);
    for (const bad of [
      { id: first.id }, { id: away.id + '~0' }, { id: workspace }, { workspaceId: workspace },
      { wakeAt: NOW }, { wakeAt: NOW + 37 * 3_600_000 }, { closedAt: NOW + 1 }, { createdAt: -1 },
      { index: -1 }, { index: HARD_MAX_OPEN_TABS }, { index: 0.5 },
    ]) expect(parseSnoozes([{ ...away, ...bad }], [], NOW)).toEqual([]);
    let raw = JSON.stringify({ snoozeTabs: true, snoozedTabs: [value], custom: true });
    const storage = { getItem: () => raw, setItem: (_: string, body: string) => { raw = body; } };
    const prefs = loadPreferences(storage);
    expect(JSON.parse(raw)).toEqual({ snoozeTabs: true, snoozedTabs: [away], custom: true });
    // Another window already restored this tab, then closed it again.
    raw = JSON.stringify({ ...prefs, snoozedTabs: [] });
    expect(savePreferences({ ...prefs, snoozedTabs: [], openTabs: [second] }, storage, prefs)).toBe(false);
    expect(savePreferences({ ...prefs, sidebarVisible: false }, storage, prefs)).toBe(false);
    expect(JSON.parse(raw).openTabs).toEqual([]);
    expect(JSON.parse(raw).snoozedTabs).toEqual([]);
  });

  it('validates a bounded native owner batch, without trusting partial malformed replies', async () => {
    const row = { id: other.id, workspace_path: workspace, created_at: other.created_at };
    const lookup = vi.fn(async () => [row]);
    const result = await verifySnoozeOwners([away, duplicate], lookup);
    expect(lookup).toHaveBeenCalledWith([other.id]);
    expect(result?.get(other.id)?.workspaceId).toEqual(await closedWorkspaceId(workspace));
    for (const bad of [[row, row], [{ ...row, title: 'sensitive' }], [{ ...row, id: primary.id }],
      [{ ...row, created_at: 0 }], [{ ...row, workspace_path: '..' }], null]) {
      expect(await verifySnoozeOwners([away], async () => bad)).toBeNull();
    }
    expect(await verifySnoozeOwners([away], async () => { throw new Error('Offline'); })).toBeNull();
    expect(await verifySnoozeOwners([away], async () => [])).toEqual(new Map());
  });

  it('keeps an exact duplicate independent of the active tab and out of recently closed results', () => {
    const s = scope([first, second], [duplicate]);
    expect(reconcileSnoozes(s, owners, awake).openTabs).toBe(s.preferences.openTabs);
    expect(reconcileSnoozes(s, owners, awake + 1).openTabs).toEqual([
      first, second, { id: duplicate.id, sessionId: other.id, lastUsedAt: awake + 1 },
    ]);
    const early = reconcileSnoozes(s, owners, NOW, duplicate);
    expect(early.openTabs.map((row) => row.id)).toEqual([duplicate.id, first.id, second.id]);
    expect(early.snoozedTabs).toEqual([]);
    expect(closedSearchRows([{ ...other, workspace_path: workspace }], '', {
      open: [first], closed: [away], snoozed: [away], excluded: new Set(), activeSessionId: primary.id,
    })).toEqual([]);
    expect(reconcileSnoozes(scope([first, second], [away]), owners, awake).snoozedTabs).toEqual([]);
  });

  it('defers overflow in deadline order without switching or evicting an existing view', () => {
    const full = Array.from({ length: HARD_MAX_OPEN_TABS }, (_, i) => ({ ...first, id: first.id + '~' + (i + 1) }));
    const s = scope(full);
    expect(reconcileSnoozes(s, owners, awake + 1)).toEqual({
      openTabs: full, snoozedTabs: [away, duplicate],
    });
    const free = full.slice(1);
    const next = reconcileSnoozes(scope(free), owners, awake + 1);
    expect(next.openTabs.slice(0, -1)).toEqual(free);
    expect(next.openTabs.at(-1)?.id).toBe(away.id);
    expect(next.snoozedTabs).toEqual([duplicate]);
    expect(reconcileSnoozes(scope(free, next.snoozedTabs), owners, awake + 1).openTabs.at(-1)?.id).toBe(duplicate.id);
  });

  it('rejects stale ownership, hidden, archived, pending, worker, missing and moved chats', () => {
    const s = scope([first, second], []);
    const target = snoozeTarget(s, first)!;
    expect(target.next).toBe(second);
    expect(sameSnoozeTarget(scope([first, { ...second }]), target)).toBe(false);
    expect(snoozeTarget(scope([first, second]), { ...first })).toBeNull();
    expect(snoozeTarget(scope([first]), first)?.next).toBeNull();
    const waiting = scope([first], [away]);
    for (const stale of [
      { ...waiting, sessionUi: { archived: [other.id], hidden: [] } },
      { ...waiting, sessionUi: { archived: [], hidden: [other.id] } },
      { ...waiting, pendingDelete: { hiddenIds: [other.id] } },
      { ...waiting, emptySessionIds: [other.id] },
      { ...waiting, board: { ...waiting.board, sessions: [{ ...other, parent_id: primary.id }] } },
      { ...waiting, board: { ...waiting.board, sessions: [{ ...other, created_at: 1 }] } },
    ]) expect(retainSnooze(stale, away, NOW)).toBe(false);
    for (const invalid of [new Map(), new Map([[other.id, { ...owners.get(other.id)!, workspaceId: '2'.repeat(64) }]]),
      new Map([[other.id, { ...owners.get(other.id)!, workspace: '/other' }]])]) {
      expect(reconcileSnoozes(waiting, invalid, awake)).toEqual({ openTabs: [first], snoozedTabs: [] });
    }
  });
});
