// T22 pure tab model: open/reuse, sync with active session, activate, close
// fallback, reopen, duplicate, cycle, ⌘1–9 indexing, close others/all, caps,
// normalization and persistence helpers.
import { describe, expect, it } from 'vitest';
import {
  MAX_CLOSED_TABS,
  MAX_OPEN_TABS,
  activateTab,
  closeAllTabs,
  closeOtherTabs,
  closeTabRecord,
  cycleTab,
  duplicateTab,
  makeTabId,
  normalizeActiveTabId,
  normalizeOpenTabs,
  openSessionTab,
  reopenTab,
  syncTabsWithSession,
  tabAt,
} from '../lib/tabs';

const t = (sessionId: string, id = `tab:${sessionId}`) => ({ id, sessionId });

describe('T22 tabs model', () => {
  it('creates unique tab ids, including duplicate suffixes', () => {
    expect(makeTabId('a1', [])).toBe('tab:a1');
    expect(makeTabId('a1', [t('a1')])).toBe('tab:a1~2');
    expect(makeTabId('a1', [t('a1'), t('a1', 'tab:a1~2')])).toBe('tab:a1~3');
    expect(makeTabId('b2', [t('a1')])).toBe('tab:b2');
  });

  it('syncs tabs with the active session: keeps active duplicate tabs, reuses existing tabs, adds new ones', () => {
    const dup = [t('a1'), t('a1', 'tab:a1~2')];
    // Active duplicate tab stays active even though another tab shares the session.
    expect(syncTabsWithSession(dup, 'tab:a1~2', 'a1')).toEqual({ tabs: dup, activeTabId: 'tab:a1~2' });
    // Same session in an existing tab → activates it instead of adding.
    const tabs = [t('a1'), t('b2')];
    expect(syncTabsWithSession(tabs, 'tab:a1', 'b2')).toEqual({ tabs, activeTabId: 'tab:b2' });
    // New session → appended and active.
    expect(syncTabsWithSession(tabs, 'tab:a1', 'c3')).toEqual({
      tabs: [...tabs, t('c3')],
      activeTabId: 'tab:c3',
    });
    // No active session clears activeTabId but keeps open tabs.
    expect(syncTabsWithSession(tabs, 'tab:a1', null)).toEqual({ tabs, activeTabId: null });
  });

  it('explicitly opens a session tab, reusing an existing one and capping at 15', () => {
    const tabs = [t('a1'), t('b2')];
    expect(openSessionTab(tabs, 'tab:a1', 'b2')).toEqual({ tabs, activeTabId: 'tab:b2' });
    expect(openSessionTab(tabs, 'tab:a1', 'c3')).toEqual({ tabs: [...tabs, t('c3')], activeTabId: 'tab:c3' });

    const full = Array.from({ length: MAX_OPEN_TABS }, (_, i) => t(`s${i}`));
    const opened = openSessionTab(full, 'tab:s0', 'new');
    expect(opened.tabs).toHaveLength(MAX_OPEN_TABS);
    expect(opened.tabs.map((tab) => tab.sessionId)).not.toContain('s0');
    expect(opened.tabs[opened.tabs.length - 1]).toEqual(t('new'));
    expect(opened.activeTabId).toBe('tab:new');
    // syncing a new session at the cap also evicts the oldest tab.
    const synced = syncTabsWithSession(full, 'tab:s0', 'new');
    expect(synced.tabs).toHaveLength(MAX_OPEN_TABS);
    expect(synced.tabs[0]).toEqual(t('s1'));
    expect(synced.activeTabId).toBe('tab:new');
  });

  it('activates by id and ignores unknown ids', () => {
    const tabs = [t('a1'), t('b2')];
    expect(activateTab(tabs, 'tab:a1', 'tab:b2')).toEqual({ tabs, activeTabId: 'tab:b2' });
    expect(activateTab(tabs, 'tab:a1', 'tab:nope')).toEqual({ tabs, activeTabId: 'tab:a1' });
  });

  it('closes tabs with neighbour selection, non-active close, and last-tab Home fallback', () => {
    const tabs = [t('a1'), t('b2'), t('c3')];
    // Closing the active middle tab selects the right neighbour.
    expect(closeTabRecord(tabs, 'tab:b2', 'tab:b2')).toEqual({
      tabs: [t('a1'), t('c3')],
      activeTabId: 'tab:c3',
      closed: t('b2'),
      nextSessionId: 'c3',
    });
    // Closing the active last tab selects the left neighbour.
    expect(closeTabRecord(tabs, 'tab:c3', 'tab:c3')).toEqual({
      tabs: [t('a1'), t('b2')],
      activeTabId: 'tab:b2',
      closed: t('c3'),
      nextSessionId: 'b2',
    });
    // Closing a non-active tab keeps the active session and needs no switch.
    expect(closeTabRecord(tabs, 'tab:a1', 'tab:c3')).toEqual({
      tabs: [t('a1'), t('b2')],
      activeTabId: 'tab:a1',
      closed: t('c3'),
      nextSessionId: null,
    });
    // Closing the last active tab → no active tab / Home.
    expect(closeTabRecord([t('a1')], 'tab:a1', 'tab:a1')).toEqual({
      tabs: [],
      activeTabId: null,
      closed: t('a1'),
      nextSessionId: null,
    });
    // Unknown id is a no-op.
    expect(closeTabRecord(tabs, 'tab:a1', 'tab:zzz').closed).toBeNull();
  });

  it('reopens the last closed tab by id, reactivating it; respects caps', () => {
    const tabs = [t('a1')];
    const reopened = reopenTab(tabs, 'tab:a1', t('b2'));
    expect(reopened).toEqual({ tabs: [t('a1'), t('b2')], activeTabId: 'tab:b2', restored: t('b2') });
    expect(reopenTab(tabs, 'tab:a1', null)).toEqual({ tabs, activeTabId: 'tab:a1', restored: null });
    // Existing id → just activate (no duplicate record).
    expect(reopenTab([t('a1'), t('b2')], 'tab:a1', t('b2'))).toEqual({
      tabs: [t('a1'), t('b2')],
      activeTabId: 'tab:b2',
      restored: t('b2'),
    });
    // Old id whose session is now open under a different tab id still restores.
    const reopenedClash = reopenTab([t('b2', 'tab:b2~2')], 'tab:b2~2', t('b2'));
    expect(reopenedClash.restored?.sessionId).toBe('b2');
    expect(reopenedClash.restored?.id).not.toBe('tab:b2~2');
    expect(reopenedClash.activeTabId).toBe(reopenedClash.restored?.id);
    // Cap: reopening at max drops the oldest to stay at 15.
    const full = Array.from({ length: MAX_OPEN_TABS }, (_, i) => t(`s${i}`));
    const capped = reopenTab(full, 'tab:s0', t('closed'));
    expect(capped.tabs).toHaveLength(MAX_OPEN_TABS);
    expect(capped.tabs[0]).toEqual(t('s1'));
    expect(capped.tabs[capped.tabs.length - 1]?.sessionId).toBe('closed');
    expect(MAX_CLOSED_TABS).toBeGreaterThan(1);
  });

  it('duplicates a tab as a new record for the same session, adjacent + active', () => {
    const tabs = [t('a1'), t('b2')];
    const dup = duplicateTab(tabs, 'tab:a1', 'tab:a1');
    expect(dup.duplicated).toEqual({ id: 'tab:a1~2', sessionId: 'a1' });
    expect(dup.tabs).toEqual([t('a1'), t('a1', 'tab:a1~2'), t('b2')]);
    expect(dup.activeTabId).toBe('tab:a1~2');
    // Duplicating again mints another unique id and keeps the session.
    const dup2 = duplicateTab(dup.tabs, dup.activeTabId, dup.activeTabId!);
    expect(dup2.duplicated).toEqual({ id: 'tab:a1~3', sessionId: 'a1' });
    expect(dup2.tabs).toHaveLength(4);
    // Unknown source → no-op.
    expect(duplicateTab(tabs, 'tab:a1', 'nope').duplicated).toBeNull();
    // At the cap it still duplicates by evicting another non-source tab.
    const full = Array.from({ length: MAX_OPEN_TABS }, (_, i) => t(`s${i}`));
    const capped = duplicateTab(full, 'tab:s0', 'tab:s0');
    expect(capped.tabs).toHaveLength(MAX_OPEN_TABS);
    expect(capped.tabs.filter((tab) => tab.sessionId === 's0')).toHaveLength(2);
    expect(capped.activeTabId).toBe(capped.duplicated?.id);
  });

  it('cycles tabs with wrap-around and maps ⌘1–9 indices', () => {
    const tabs = [t('a1'), t('b2'), t('c3')];
    expect(cycleTab(tabs, 'tab:a1', 1)).toBe('tab:b2');
    expect(cycleTab(tabs, 'tab:c3', 1)).toBe('tab:a1');
    expect(cycleTab(tabs, 'tab:a1', -1)).toBe('tab:c3');
    expect(cycleTab(tabs, 'tab:b2', -1)).toBe('tab:a1');
    expect(cycleTab(tabs, 'tab:missing', 1)).toBe('tab:a1');
    expect(cycleTab([], null, 1)).toBeNull();
    expect(tabAt(tabs, 0)).toEqual(t('a1'));
    expect(tabAt(tabs, 2)).toEqual(t('c3'));
    expect(tabAt(tabs, 3)).toBeNull();
    expect(tabAt(tabs, -1)).toBeNull();
    expect(tabAt(tabs, 1.5)).toBeNull();
  });

  it('closes others and all tabs with the closed records returned', () => {
    const tabs = [t('a1'), t('b2'), t('c3')];
    expect(closeOtherTabs(tabs, 'tab:b2', 'tab:b2')).toEqual({
      state: { tabs: [t('b2')], activeTabId: 'tab:b2' },
      closed: [t('a1'), t('c3')],
    });
    expect(closeOtherTabs(tabs, 'tab:b2', 'tab:nope').closed).toEqual([]);
    expect(closeAllTabs(tabs)).toEqual({
      state: { tabs: [], activeTabId: null },
      closed: tabs,
    });
  });

  it('normalizes persisted tab records defensively (types, dedupe, caps, active validation)', () => {
    expect(normalizeOpenTabs(null)).toEqual([]);
    expect(normalizeOpenTabs('nope')).toEqual([]);
    expect(normalizeOpenTabs([null, 1, {}, { id: 'x' }, { sessionId: 's' }, { id: ' ', sessionId: 's' }])).toEqual([]);
    expect(normalizeOpenTabs([{ id: 'tab:a', sessionId: 'a' }, { id: 'tab:a', sessionId: 'a2' }, { id: 'tab:b', sessionId: 'b' }])).toEqual([t('a'), t('b')]);
    const many = Array.from({ length: 30 }, (_, i) => ({ id: `tab:s${i}`, sessionId: `s${i}` }));
    expect(normalizeOpenTabs(many)).toHaveLength(MAX_OPEN_TABS);
    expect(normalizeActiveTabId([t('a'), t('b')], 'tab:b')).toBe('tab:b');
    expect(normalizeActiveTabId([t('a')], 'tab:nope')).toBeNull();
    expect(normalizeActiveTabId([], 'tab:a')).toBeNull();
    expect(normalizeActiveTabId([t('a')], 42)).toBeNull();
  });
});
