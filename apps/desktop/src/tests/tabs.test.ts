// T22 + T73 pure tab model: auto-open/reuse/touch, LRU auto-eviction with
// protected tabs (pinned/running/active), protected overflow + hard ceiling,
// activate, close fallback, reopen stack, duplicate, cycle, ⌘1–9 indexing,
// close others/all, archived-tab pruning, normalization and persistence helpers.
import { describe, expect, it } from 'vitest';
import {
  HARD_MAX_OPEN_TABS,
  MAX_AUTO_TABS,
  MAX_CLOSED_TABS,
  MAX_OPEN_TABS,
  activateTab,
  closeAllTabs,
  closeOtherTabs,
  closeTabRecord,
  cycleTab,
  duplicateTab,
  excludeSessionTabs,
  lruEvictionCandidate,
  makeTabId,
  normalizeActiveTabId,
  normalizeOpenTabs,
  openSessionTab,
  pruneTabs,
  readPreviousTab,
  reopenTab,
  runningSessionIdsForTabs,
  syncTabsWithSession,
  tabAt,
  tabTitleAttribute,
} from '../lib/tabs';

const t = (sessionId: string, id = `tab:${sessionId}`, lastUsedAt?: number) =>
  lastUsedAt === undefined ? { id, sessionId } : { id, sessionId, lastUsedAt };
const sessions = (tabs: readonly { sessionId: string }[]) => tabs.map((tab) => tab.sessionId);

describe('previous primary tab', () => {
  const tab = t('s', 'tab:s~2', 25);
  const saved = { ...tab, workspaceId: 'a'.repeat(64), createdAt: 11 };
  const raw = JSON.stringify(saved);

  it('requires the exact duplicate and its original recency', () => {
    expect(readPreviousTab(raw, [t('s'), tab])).toEqual(saved);
    for (const tabs of [[t('s')], [tab, tab], [t('s', tab.id)], [t('s', tab.id, 26)], [t('other', tab.id, 25)]]) {
      expect(readPreviousTab(raw, tabs)).toBeUndefined();
    }
  });

  it('ignores broken, unbounded, unowned and legacy history', () => {
    for (const text of [null, '{', 'null', JSON.stringify(tab), ' '.repeat(1024) + raw,
      JSON.stringify({ ...saved, createdAt: 0 }), JSON.stringify({ ...saved, workspaceId: '/work' }),
      JSON.stringify({ ...saved, lastUsedAt: '25' })]) {
      expect(readPreviousTab(text, [tab])).toBeUndefined();
    }
  });
});

describe('T73 tab policy constants', () => {
  it('uses a small auto-managed soft cap, a hard protected-overflow ceiling and a closed stack', () => {
    expect(MAX_AUTO_TABS).toBe(8);
    expect(MAX_OPEN_TABS).toBe(MAX_AUTO_TABS);
    expect(HARD_MAX_OPEN_TABS).toBe(20);
    expect(HARD_MAX_OPEN_TABS).toBeGreaterThan(MAX_OPEN_TABS);
    expect(MAX_CLOSED_TABS).toBe(10);
  });

  it('creates unique tab ids, including duplicate suffixes', () => {
    expect(makeTabId('a1', [])).toBe('tab:a1');
    expect(makeTabId('a1', [t('a1')])).toBe('tab:a1~2');
    expect(makeTabId('a1', [t('a1'), t('a1', 'tab:a1~2')])).toBe('tab:a1~3');
    expect(makeTabId('b2', [t('a1')])).toBe('tab:b2');
  });

  it('describes tab state marks in the title attribute', () => {
    const base = { title: 'Review the CI workflow', busy: false };
    expect(tabTitleAttribute(base)).toBe('Review the CI workflow');
    expect(tabTitleAttribute({ ...base, busy: true })).toBe('Review the CI workflow · Turn running');
    expect(tabTitleAttribute({ ...base, pinned: true })).toBe('Review the CI workflow · Pinned');
    expect(tabTitleAttribute({ ...base, unread: true })).toBe('Review the CI workflow · Unread');
    expect(
      tabTitleAttribute({ ...base, busy: true, pinned: true, unread: true }),
    ).toBe('Review the CI workflow · Turn running · Pinned · Unread');
  });
});

describe('T73 running / protection helpers', () => {
  it('collects running session ids from the single id, T70 list and legacy busy fallback', () => {
    expect([...runningSessionIdsForTabs({})]).toEqual([]);
    expect([...runningSessionIdsForTabs({ busy: false, runningSessionId: null })]).toEqual([]);
    // A stale single id while explicitly not busy is ignored (mirrors runningSessionIdFor).
    expect([...runningSessionIdsForTabs({ busy: false, runningSessionId: 'stale' })]).toEqual([]);
    // Legacy optimistic send: busy with no running id → the displayed session runs.
    expect([...runningSessionIdsForTabs({ busy: true, activeSessionId: 'a' })]).toEqual(['a']);
    expect([...runningSessionIdsForTabs({ busy: true, runningSessionId: 'r', activeSessionId: 'a' })]).toEqual([
      'r',
    ]);
    // T70 multi-running list, deduped against the single id and blank entries.
    expect([
      ...runningSessionIdsForTabs({
        busy: true,
        runningSessionId: 'r1',
        runningSessionIds: ['r2', 'r1', ' r3 ', ''],
        activeSessionId: 'a',
      }),
    ].sort()).toEqual(['r1', 'r2', 'r3']);
    // An explicit T70 list works even when the legacy busy flag is false.
    expect([...runningSessionIdsForTabs({ busy: false, runningSessionIds: ['r1'] })]).toEqual(['r1']);
  });

  it('picks the least-recently-used evictable tab and skips protected ones', () => {
    const tabs = [t('a', 'tab:a', 300), t('b', 'tab:b', 100), t('c', 'tab:c', 200)];
    // LRU is b (recency 100), not the first tab in array order.
    expect(lruEvictionCandidate(tabs)?.sessionId).toBe('b');
    // The active tab is never evicted.
    expect(lruEvictionCandidate(tabs, { activeTabId: 'tab:b' })?.sessionId).toBe('c');
    // Pinned / running sessions are skipped.
    expect(lruEvictionCandidate(tabs, { pinnedSessionIds: ['b'] })?.sessionId).toBe('c');
    expect(lruEvictionCandidate(tabs, { runningSessionIds: new Set(['b']) })?.sessionId).toBe('c');
    expect(
      lruEvictionCandidate(tabs, {
        pinnedSessionIds: ['b'],
        runningSessionIds: ['c'],
        activeTabId: 'tab:a',
      }),
    ).toBeNull();
    // With a protected-but-idle b/c the remaining unprotected a is the candidate.
    expect(
      lruEvictionCandidate(tabs, { pinnedSessionIds: ['b'], runningSessionIds: ['c'] })?.sessionId,
    ).toBe('a');
    // Legacy records (no lastUsedAt) sort as oldest; array order breaks ties.
    const legacy = [t('x'), t('y'), t('z')];
    expect(lruEvictionCandidate(legacy)?.sessionId).toBe('x');
    expect(lruEvictionCandidate(legacy, { activeTabId: 'tab:x' })?.sessionId).toBe('y');
    // Hard-ceiling fallback only yields pinned tabs after the unpinned ones.
    const pinnedOld = [t('p', 'tab:p', 1), t('u', 'tab:u', 500)];
    expect(lruEvictionCandidate(pinnedOld, { pinnedSessionIds: ['p'] })?.sessionId).toBe('u');
    expect(
      lruEvictionCandidate(pinnedOld, { pinnedSessionIds: ['p'], allowPinned: true })?.sessionId,
    ).toBe('u');
    expect(
      lruEvictionCandidate([t('p', 'tab:p', 1)], { pinnedSessionIds: ['p'], allowPinned: true })
        ?.sessionId,
    ).toBe('p');
    // Running tabs are never picked, even with allowPinned.
    expect(
      lruEvictionCandidate([t('p', 'tab:p', 1)], {
        pinnedSessionIds: ['p'],
        runningSessionIds: ['p'],
        allowPinned: true,
      }),
    ).toBeNull();
  });
});

describe('T22/T73 auto-open: syncTabsWithSession + openSessionTab', () => {
  it('reuses the active duplicate tab, reuses/touches an existing tab, or appends a new one', () => {
    // Active duplicate stays active even though another duplicate is earlier.
    const dup = [t('a1', 'tab:a1', 1), t('a1', 'tab:a1~2', 2)];
    const kept = syncTabsWithSession(dup, 'tab:a1~2', 'a1', { now: 50 });
    expect(kept).toEqual({ tabs: dup, activeTabId: 'tab:a1~2' });
    expect(kept.tabs).toBe(dup);

    // Existing tab: activated and marked most-recently-used; no new tab.
    const tabs = [t('a1', 'tab:a1', 100), t('b2', 'tab:b2', 200)];
    const reused = syncTabsWithSession(tabs, 'tab:a1', 'b2', { now: 300 });
    expect(reused.activeTabId).toBe('tab:b2');
    expect(reused.tabs).toEqual([t('a1', 'tab:a1', 100), t('b2', 'tab:b2', 300)]);
    // Inputs are never mutated.
    expect(tabs[1]?.lastUsedAt).toBe(200);

    // New session: appended last, active, with a fresh recency.
    const added = syncTabsWithSession(tabs, 'tab:a1', 'c3', { now: 300 });
    expect(added).toEqual({
      tabs: [t('a1', 'tab:a1', 100), t('b2', 'tab:b2', 200), t('c3', 'tab:c3', 300)],
      activeTabId: 'tab:c3',
    });
    expect(openSessionTab(tabs, 'tab:a1', 'c3', { now: 300 })).toMatchObject({
      tabs: added.tabs,
      activeTabId: 'tab:c3',
      created: true,
      evicted: [],
    });
    expect(openSessionTab(tabs, 'tab:a1', 'c3', { now: 300 }).tab).toEqual(t('c3', 'tab:c3', 300));
  });

  it('keeps an explicit open of the active session as a no-op with the same array reference', () => {
    const tabs = [t('a1', 'tab:a1', 100), t('b2', 'tab:b2', 200)];
    const result = syncTabsWithSession(tabs, 'tab:a1', 'a1', { now: 400 });
    expect(result.tabs).toBe(tabs);
    expect(result.activeTabId).toBe('tab:a1');
    // Duplicated session tabs still share one session: reuse activates the first.
    const noDup = syncTabsWithSession(tabs, 'tab:a1', 'b2', { now: 400 });
    expect(noDup.tabs).toHaveLength(2);
  });

  it('backfills a legacy active tab without lastUsedAt once, then stays a no-op', () => {
    const legacy = [t('a1', 'tab:a1'), t('b2', 'tab:b2')];
    const first = syncTabsWithSession(legacy, 'tab:a1', 'a1', { now: 500 });
    expect(first.tabs).toEqual([t('a1', 'tab:a1', 500), t('b2', 'tab:b2')]);
    expect(first.activeTabId).toBe('tab:a1');
    const second = syncTabsWithSession(first.tabs, 'tab:a1', 'a1', { now: 600 });
    expect(second.tabs).toBe(first.tabs);
  });

  it('clears the active tab for null sessions (Home / drafts) but keeps the open tabs', () => {
    const tabs = [t('a1', 'tab:a1', 100), t('b2', 'tab:b2', 200)];
    expect(syncTabsWithSession(tabs, 'tab:a1', null)).toEqual({ tabs, activeTabId: null });
    expect(syncTabsWithSession(tabs, 'tab:a1', '   ')).toEqual({ tabs, activeTabId: null });
    // A session id is trimmed to match its tab.
    expect(syncTabsWithSession(tabs, 'tab:a1', ' b2 ', { now: 300 }).activeTabId).toBe('tab:b2');
  });

  it('auto-evicts the LRU unprotected tab past the cap, never the active/running/pinned ones', () => {
    const full = Array.from({ length: MAX_OPEN_TABS }, (_, i) =>
      t(`s${i}`, `tab:s${i}`, (i + 1) * 100),
    );
    // s0 is oldest overall but pinned; s1 is running; s7 is the active session.
    const opened = openSessionTab(full, 'tab:s7', 'new', {
      pinnedSessionIds: ['s0'],
      runningSessionIds: ['s1'],
      now: 10_000,
    });
    expect(opened.tabs).toHaveLength(MAX_OPEN_TABS);
    expect(opened.evicted.map((tab) => tab.sessionId)).toEqual(['s2']);
    expect(sessions(opened.tabs)).toEqual(['s0', 's1', 's3', 's4', 's5', 's6', 's7', 'new']);
    expect(opened.activeTabId).toBe('tab:new');
    expect(opened.tabs[opened.tabs.length - 1]).toEqual(t('new', 'tab:new', 10_000));
    expect(opened.created).toBe(true);

    // Same policy through the sync entry point (what App's effect calls).
    const synced = syncTabsWithSession(full, 'tab:s7', 'new', {
      pinnedSessionIds: new Set(['s0']),
      runningSessionIds: new Set(['s1']),
      now: 10_000,
    });
    expect(synced.tabs).toEqual(opened.tabs);
    expect(synced.activeTabId).toBe('tab:new');
  });

  it('evicts by recency, not array order, and the previous active tab can yield once replaced', () => {
    // Array order is not recency order (switching never reorders the strip).
    const tabs = [t('a', 'tab:a', 500), t('b', 'tab:b', 100), t('c', 'tab:c', 300)];
    const opened = openSessionTab(tabs, 'tab:a', 'new', { now: 600, maxTabs: 3 });
    expect(opened.evicted.map((tab) => tab.sessionId)).toEqual(['b']);
    expect(sessions(opened.tabs)).toEqual(['a', 'c', 'new']);

    // The previously active tab is not protected once the incoming tab is the
    // active one: as the LRU idle tab it yields like any other unprotected tab.
    const previous = [t('old-active', 'tab:old', 1), t('recent', 'tab:recent', 50)];
    const switched = openSessionTab(previous, 'tab:old', 'incoming', {
      maxTabs: 2,
      now: 100,
    });
    expect(switched.evicted.map((tab) => tab.sessionId)).toEqual(['old-active']);
    expect(sessions(switched.tabs)).toEqual(['recent', 'incoming']);
    expect(switched.activeTabId).toBe('tab:incoming');
  });

  it('allows protected overflow when every tab is pinned/running, up to the hard ceiling', () => {
    const protectedTabs = Array.from({ length: MAX_OPEN_TABS }, (_, i) =>
      t(`p${i}`, `tab:p${i}`, i + 1),
    );
    const pinned = sessions(protectedTabs.slice(0, 5));
    const running = sessions(protectedTabs.slice(5));
    const opened = openSessionTab(protectedTabs, 'tab:p0', 'new', {
      pinnedSessionIds: pinned,
      runningSessionIds: running,
      now: 999,
    });
    expect(opened.tabs).toHaveLength(MAX_OPEN_TABS + 1);
    expect(opened.evicted).toEqual([]);
    expect(opened.activeTabId).toBe('tab:new');
    expect(sessions(opened.tabs)).toEqual([...sessions(protectedTabs), 'new']);
  });

  it('recycles the LRU idle pinned tab only past the hard ceiling (20)', () => {
    const pinnedTabs = Array.from({ length: HARD_MAX_OPEN_TABS }, (_, i) =>
      t(`p${i}`, `tab:p${i}`, i + 1),
    );
    const allPinned = sessions(pinnedTabs);
    const opened = openSessionTab(pinnedTabs, 'tab:p19', 'new', {
      pinnedSessionIds: allPinned,
      now: 500,
    });
    expect(opened.tabs).toHaveLength(HARD_MAX_OPEN_TABS);
    expect(opened.evicted.map((tab) => tab.sessionId)).toEqual(['p0']);
    expect(sessions(opened.tabs)).not.toContain('p0');
    expect(opened.tabs[opened.tabs.length - 1]).toEqual(t('new', 'tab:new', 500));

    // Custom caps: with hardMaxTabs === maxTabs, pinned overflow has no room
    // and the LRU idle pinned tab yields.
    const twoPinned = [t('p0', 'tab:p0', 1), t('p1', 'tab:p1', 2)];
    const squeezed = openSessionTab(twoPinned, 'tab:p0', 'new', {
      pinnedSessionIds: ['p0', 'p1'],
      maxTabs: 2,
      hardMaxTabs: 2,
      now: 10,
    });
    expect(sessions(squeezed.tabs)).toEqual(['p1', 'new']);
    expect(squeezed.evicted.map((tab) => tab.sessionId)).toEqual(['p0']);
  });

  it('never auto-closes running or active tabs, even past the hard ceiling', () => {
    const runningTabs = Array.from({ length: HARD_MAX_OPEN_TABS }, (_, i) =>
      t(`r${i}`, `tab:r${i}`, i + 1),
    );
    const allRunning = sessions(runningTabs);
    const opened = openSessionTab(runningTabs, 'tab:r0', 'new', {
      runningSessionIds: allRunning,
      now: 1000,
    });
    expect(opened.tabs).toHaveLength(HARD_MAX_OPEN_TABS + 1);
    expect(opened.evicted).toEqual([]);
    expect(opened.activeTabId).toBe('tab:new');

    // A mix: running tabs survive while idle pinned tabs are recycled at the
    // ceiling. 18 idle pinned + 2 running = 20; opening a new session drops the
    // LRU idle pinned tab, never a running one.
    const mixed = Array.from({ length: HARD_MAX_OPEN_TABS }, (_, i) =>
      t(`m${i}`, `tab:m${i}`, i + 1),
    );
    const openedMixed = openSessionTab(mixed, 'tab:m19', 'new', {
      pinnedSessionIds: sessions(mixed),
      runningSessionIds: ['m17', 'm18', 'm19'],
      now: 1000,
    });
    expect(openedMixed.evicted.map((tab) => tab.sessionId)).toEqual(['m0']);
    expect(sessions(openedMixed.tabs)).toEqual(
      expect.arrayContaining(['m17', 'm18', 'm19', 'new']),
    );
    expect(openedMixed.tabs).toHaveLength(HARD_MAX_OPEN_TABS);
  });

  it('auto-manages a sequential run of opens: only the cap remains and the oldest unprotected go first', () => {
    let tabs: ReturnType<typeof t>[] = [];
    let activeTabId: string | null = null;
    const ids = Array.from({ length: 10 }, (_, i) => `s${i}`);
    for (let i = 0; i < ids.length; i += 1) {
      const id = ids[i]!;
      const result = openSessionTab(tabs, activeTabId, id, {
        pinnedSessionIds: ['s0'],
        now: 1000 + i,
      });
      tabs = result.tabs as ReturnType<typeof t>[];
      activeTabId = result.activeTabId;
      // The current session is always in the strip and selected.
      expect(tabs.some((tab) => tab.sessionId === id && tab.id === activeTabId)).toBe(true);
      expect(tabs.length).toBeLessThanOrEqual(MAX_OPEN_TABS);
    }
    expect(sessions(tabs)).toEqual(['s0', 's3', 's4', 's5', 's6', 's7', 's8', 's9']);
    expect(activeTabId).toBe('tab:s9');
    // Navigating back to an auto-evicted session auto-opens a fresh tab.
    const back = openSessionTab(tabs, activeTabId, 's1', {
      pinnedSessionIds: ['s0'],
      now: 5000,
    });
    expect(back.created).toBe(true);
    expect(back.evicted.map((tab) => tab.sessionId)).toEqual(['s3']);
    expect(back.tabs.some((tab) => tab.sessionId === 's1' && tab.id === back.activeTabId)).toBe(true);
  });
});

describe('T22/T73 activate, close, reopen, duplicate', () => {
  it('forgets every duplicate in a deleted tree without dropping the rest of the history', () => {
    const tabs = [t('a'), t('parent'), t('child'), t('b'), t('parent', 'tab:parent~2')];
    expect(excludeSessionTabs(tabs, new Set(['parent', 'child']))).toEqual([t('a'), t('b')]);
  });

  it('reopens under a fresh ID when the original ID now belongs to a different session', () => {
    const other = t('other', 'tab:closed');
    const result = reopenTab([other], other.id, t('closed'));
    expect(result.tabs[0]).toEqual(other);
    expect(result.restored?.sessionId).toBe('closed');
    expect(result.activeTabId).toBe('tab:closed~2');
  });

  it('activates a tab by id and marks it most-recently-used; unknown ids are ignored', () => {
    const tabs = [t('a1', 'tab:a1', 100), t('b2', 'tab:b2', 200)];
    expect(activateTab(tabs, 'tab:a1', 'tab:b2', { now: 300 })).toEqual({
      tabs: [t('a1', 'tab:a1', 100), t('b2', 'tab:b2', 300)],
      activeTabId: 'tab:b2',
    });
    expect(activateTab(tabs, 'tab:a1', 'tab:nope', { now: 300 }).activeTabId).toBe('tab:a1');
    // Switching tabs never reorders the visible strip.
    const switched = activateTab(tabs, 'tab:b2', 'tab:a1', { now: 400 });
    expect(switched.tabs.map((tab) => tab.id)).toEqual(['tab:a1', 'tab:b2']);
    expect(switched.tabs[0]?.lastUsedAt).toBe(400);
  });

  it('closes tabs with neighbour selection, touching the neighbour; non-active close and last-tab Home fallback', () => {
    const tabs = [t('a1', 'tab:a1', 1), t('b2', 'tab:b2', 2), t('c3', 'tab:c3', 3)];
    // Closing the active middle tab selects the right neighbour (touched).
    expect(closeTabRecord(tabs, 'tab:b2', 'tab:b2', { now: 10 })).toEqual({
      tabs: [t('a1', 'tab:a1', 1), t('c3', 'tab:c3', 10)],
      activeTabId: 'tab:c3',
      closed: t('b2', 'tab:b2', 2),
      nextSessionId: 'c3',
    });
    // Closing the active last tab selects the left neighbour (touched).
    expect(closeTabRecord(tabs, 'tab:c3', 'tab:c3', { now: 10 })).toEqual({
      tabs: [t('a1', 'tab:a1', 1), t('b2', 'tab:b2', 10)],
      activeTabId: 'tab:b2',
      closed: t('c3', 'tab:c3', 3),
      nextSessionId: 'b2',
    });
    // Closing a non-active tab keeps the active session and needs no switch.
    expect(closeTabRecord(tabs, 'tab:a1', 'tab:c3', { now: 10 })).toEqual({
      tabs: [t('a1', 'tab:a1', 1), t('b2', 'tab:b2', 2)],
      activeTabId: 'tab:a1',
      closed: t('c3', 'tab:c3', 3),
      nextSessionId: null,
    });
    // Legacy records: closing the active tab backfills the neighbour's recency.
    const legacy = [t('a1', 'tab:a1'), t('b2', 'tab:b2')];
    expect(closeTabRecord(legacy, 'tab:a1', 'tab:a1', { now: 10 })).toEqual({
      tabs: [t('b2', 'tab:b2', 10)],
      activeTabId: 'tab:b2',
      closed: t('a1', 'tab:a1'),
      nextSessionId: 'b2',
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
    // Inputs are not mutated.
    expect(tabs[1]).toEqual(t('b2', 'tab:b2', 2));
  });

  it('reopens a closed tab by id as most-recently-used; existing ids activate; clash mints a new id', () => {
    const tabs = [t('a1', 'tab:a1', 1)];
    const reopened = reopenTab(tabs, 'tab:a1', t('b2', 'tab:b2', 5), { now: 10 });
    expect(reopened).toEqual({
      tabs: [t('a1', 'tab:a1', 1), t('b2', 'tab:b2', 10)],
      activeTabId: 'tab:b2',
      restored: t('b2', 'tab:b2', 10),
      evicted: [],
    });
    expect(reopenTab(tabs, 'tab:a1', null)).toEqual({
      tabs: [t('a1', 'tab:a1', 1)],
      activeTabId: 'tab:a1',
      restored: null,
      evicted: [],
    });
    // Existing id → activate + touch (no duplicate record).
    expect(reopenTab([t('a1', 'tab:a1', 1), t('b2', 'tab:b2', 2)], 'tab:a1', t('b2'), { now: 20 })).toEqual({
      tabs: [t('a1', 'tab:a1', 1), t('b2', 'tab:b2', 20)],
      activeTabId: 'tab:b2',
      restored: t('b2', 'tab:b2', 20),
      evicted: [],
    });
    // Old id whose session is now open under a different tab id still restores.
    const reopenedClash = reopenTab([t('b2', 'tab:b2~2', 1)], 'tab:b2~2', t('b2'), { now: 20 });
    expect(reopenedClash.restored?.sessionId).toBe('b2');
    expect(reopenedClash.restored?.id).toBe('tab:b2');
    expect(reopenedClash.activeTabId).toBe('tab:b2');
    expect(reopenedClash.tabs).toHaveLength(2);
  });

  it('restores exact duplicate slots for every surviving view and every close-all priority', () => {
    const originalOrder = [t('a'), t('b'), t('a', 'tab:a~2'), t('c')];
    for (const current of originalOrder) {
      const others = closeOtherTabs(originalOrder, current.id, current.id);
      const all = closeAllTabs(originalOrder);
      for (const [live, stack] of [
        [others.state.tabs, others.closed],
        [all.state.tabs, [...all.closed.filter(tab => tab.id !== current.id), current]],
      ] as const) {
        let tabs = live;
        for (const closed of [...stack].reverse()) {
          const result = reopenTab(tabs, tabs[0]?.id ?? null, closed, { originalOrder });
          expect(result.activeTabId).toBe(closed.id);
          tabs = result.tabs;
          const ids = tabs.map(tab => tab.id);
          expect(ids).toEqual(originalOrder.map(tab => tab.id).filter(id => ids.includes(id)));
        }
        expect(tabs.map(tab => tab.id)).toEqual(originalOrder.map(tab => tab.id));
      }
    }
  });

  it('uses exact surviving neighbors, ignores reused IDs and keeps later moves and LRU protection', () => {
    const a = t('a', 'first', 1);
    const b = t('b', 'middle', 2);
    const duplicate = t('a', 'duplicate', 3);
    const c = t('c', 'last', 4);
    const x = t('x', 'duplicate', 5);
    const originalOrder = [a, b, duplicate, c];
    const order = (tabs: typeof originalOrder) => reopenTab(tabs, 'first', b, { originalOrder }).tabs.map(tab => tab.id);
    expect(order([x, a, c])).toEqual(['duplicate', 'first', 'middle', 'last']);
    expect(order([duplicate, a, c])).toEqual(['duplicate', 'middle', 'first', 'last']);
    expect(order([c, x])).toEqual(['middle', 'last', 'duplicate']);
    expect(order([t('y'), x])).toEqual(['tab:y', 'middle', 'duplicate']);
    expect(order([c, b, a])).toEqual(['last', 'middle', 'first']);
    const capped = reopenTab([a, duplicate, c], 'first', b, {
      originalOrder, now: 10, maxTabs: 3, pinnedSessionIds: new Set(['a']),
    });
    expect(capped.tabs).toEqual([a, { ...b, lastUsedAt: 10 }, duplicate]);
    expect(capped.evicted).toEqual([c]);
    expect(capped.tabs[1]).not.toHaveProperty('originalOrder');
  });

  it('reopen applies the auto caps: LRU unprotected evicted, protected overflow, hard ceiling, tiny caps', () => {
    const full = Array.from({ length: MAX_OPEN_TABS }, (_, i) =>
      t(`s${i}`, `tab:s${i}`, (i + 1) * 100),
    );
    // LRU unprotected s0 (rec 100) yields; the active s6 and pinned s1 stay.
    const capped = reopenTab(full, 'tab:s6', t('closed', 'tab:closed', 1), {
      pinnedSessionIds: ['s1'],
      now: 5000,
    });
    expect(capped.tabs).toHaveLength(MAX_OPEN_TABS);
    expect(capped.evicted.map((tab) => tab.sessionId)).toEqual(['s0']);
    expect(sessions(capped.tabs)).toContain('closed');
    expect(sessions(capped.tabs)).toContain('s1');
    expect(sessions(capped.tabs)).toContain('s6');
    expect(capped.activeTabId).toBe('tab:closed');
    expect(capped.tabs[capped.tabs.length - 1]).toEqual(t('closed', 'tab:closed', 5000));

    // All existing tabs protected: 8 pinned + reopened → 9 (protected overflow).
    const pinnedFull = Array.from({ length: MAX_OPEN_TABS }, (_, i) =>
      t(`p${i}`, `tab:p${i}`, i + 1),
    );
    const allPinned = sessions(pinnedFull);
    const overflow = reopenTab(pinnedFull, 'tab:p0', t('closed', 'tab:closed'), {
      pinnedSessionIds: allPinned,
      now: 900,
    });
    expect(overflow.tabs).toHaveLength(MAX_OPEN_TABS + 1);
    expect(overflow.evicted).toEqual([]);
    expect(overflow.restored?.sessionId).toBe('closed');

    // At the hard ceiling with everything pinned, the LRU idle pin yields.
    const hardFull = Array.from({ length: HARD_MAX_OPEN_TABS }, (_, i) =>
      t(`h${i}`, `tab:h${i}`, i + 1),
    );
    const hard = reopenTab(hardFull, 'tab:h19', t('closed', 'tab:closed'), {
      pinnedSessionIds: sessions(hardFull),
      now: 900,
    });
    expect(hard.tabs).toHaveLength(HARD_MAX_OPEN_TABS);
    expect(hard.evicted.map((tab) => tab.sessionId)).toEqual(['h0']);
    expect(hard.restored?.sessionId).toBe('closed');

    // Tiny cap: the reopened record itself must survive (it is active).
    const tiny = reopenTab([t('a1', 'tab:a1', 1)], 'tab:a1', t('b2'), {
      maxTabs: 1,
      now: 10,
    });
    expect(sessions(tiny.tabs)).toEqual(['b2']);
    expect(tiny.restored?.sessionId).toBe('b2');
    expect(tiny.evicted.map((tab) => tab.sessionId)).toEqual(['a1']);
    expect(MAX_CLOSED_TABS).toBeGreaterThan(1);
  });

  it('duplicates a tab as an adjacent, active new record for the same session; caps apply', () => {
    const tabs = [t('a1', 'tab:a1', 1), t('b2', 'tab:b2', 2)];
    const dup = duplicateTab(tabs, 'tab:a1', 'tab:a1', { now: 10 });
    expect(dup.duplicated).toEqual({ id: 'tab:a1~2', sessionId: 'a1', lastUsedAt: 11 });
    expect(dup.tabs).toEqual([
      t('a1', 'tab:a1', 10),
      { id: 'tab:a1~2', sessionId: 'a1', lastUsedAt: 11 },
      t('b2', 'tab:b2', 2),
    ]);
    expect(dup.activeTabId).toBe('tab:a1~2');
    expect(dup.evicted).toEqual([]);
    // Duplicating again mints another unique id and keeps the session.
    const dup2 = duplicateTab(dup.tabs, dup.activeTabId, dup.activeTabId!, { now: 20 });
    expect(dup2.duplicated?.id).toBe('tab:a1~3');
    expect(dup2.tabs).toHaveLength(4);
    // Unknown source → no-op.
    expect(duplicateTab(tabs, 'tab:a1', 'nope').duplicated).toBeNull();

    // At the cap it duplicates by evicting the LRU unprotected non-source tab.
    const full = Array.from({ length: MAX_OPEN_TABS }, (_, i) =>
      t(`s${i}`, `tab:s${i}`, (i + 1) * 100),
    );
    const capped = duplicateTab(full, 'tab:s0', 'tab:s0', {
      pinnedSessionIds: ['s1'],
      runningSessionIds: ['s2'],
      now: 10_000,
    });
    expect(capped.tabs).toHaveLength(MAX_OPEN_TABS);
    expect(capped.tabs.filter((tab) => tab.sessionId === 's0')).toHaveLength(2);
    expect(capped.evicted.map((tab) => tab.sessionId)).toEqual(['s3']);
    expect(capped.activeTabId).toBe(capped.duplicated?.id);

    // Every tab protected → overflow rather than closing a pinned/running tab.
    const protectedTabs = Array.from({ length: MAX_OPEN_TABS }, (_, i) =>
      t(`p${i}`, `tab:p${i}`, i + 1),
    );
    const protectedDup = duplicateTab(protectedTabs, 'tab:p0', 'tab:p0', {
      pinnedSessionIds: sessions(protectedTabs),
      now: 900,
    });
    expect(protectedDup.tabs).toHaveLength(MAX_OPEN_TABS + 1);
    expect(protectedDup.evicted).toEqual([]);
    expect(protectedDup.tabs.filter((tab) => tab.sessionId === 'p0')).toHaveLength(2);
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

  it('closes others and all tabs, touching the kept tab and returning the closed records', () => {
    const tabs = [t('a1', 'tab:a1', 1), t('b2', 'tab:b2', 2), t('c3', 'tab:c3', 3)];
    expect(closeOtherTabs(tabs, 'tab:b2', 'tab:b2', { now: 10 })).toEqual({
      state: { tabs: [t('b2', 'tab:b2', 10)], activeTabId: 'tab:b2' },
      closed: [t('a1', 'tab:a1', 1), t('c3', 'tab:c3', 3)],
    });
    expect(closeOtherTabs(tabs, 'tab:b2', 'tab:nope').closed).toEqual([]);
    expect(closeAllTabs(tabs)).toEqual({
      state: { tabs: [], activeTabId: null },
      closed: tabs,
    });
  });

  it('prunes auto-closed tabs (archived) while keeping the displayed session and its duplicates', () => {
    const tabs = [
      t('archived', 'tab:archived', 1),
      t('active', 'tab:active', 2),
      t('active', 'tab:active~2', 3),
      t('child-of-archived', 'tab:child', 4),
      t('kept', 'tab:kept', 5),
    ];
    const archived = new Set(['archived', 'child-of-archived', 'active']);
    const pruned = pruneTabs(tabs, 'active', (sessionId) => archived.has(sessionId));
    expect(pruned.closed.map((tab) => tab.id)).toEqual(['tab:archived', 'tab:child']);
    expect(pruned.tabs.map((tab) => tab.id)).toEqual(['tab:active', 'tab:active~2', 'tab:kept']);
    // Nothing to prune → the same tab records are returned (no active change).
    const none = pruneTabs(tabs, 'active', () => false);
    expect(none.closed).toEqual([]);
    expect(none.tabs).toEqual(tabs);
  });
});

describe('T22/T73 persisted normalization', () => {
  it('normalizes persisted tab records defensively (types, dedupe, caps, recency, active validation)', () => {
    expect(normalizeOpenTabs(null)).toEqual([]);
    expect(normalizeOpenTabs('nope')).toEqual([]);
    expect(normalizeOpenTabs([null, 1, {}, { id: 'x' }, { sessionId: 's' }, { id: ' ', sessionId: 's' }])).toEqual([]);
    expect(
      normalizeOpenTabs([
        { id: 'tab:a', sessionId: 'a' },
        { id: 'tab:a', sessionId: 'a2' },
        { id: 'tab:b', sessionId: 'b' },
      ]),
    ).toEqual([t('a'), t('b')]);
    // T73 recency: finite non-negative numbers survive; malformed ones are dropped.
    expect(
      normalizeOpenTabs([
        { id: 'tab:a', sessionId: 'a', lastUsedAt: 1234 },
        { id: 'tab:b', sessionId: 'b', lastUsedAt: -5 },
        { id: 'tab:c', sessionId: 'c', lastUsedAt: 'soon' },
        { id: 'tab:d', sessionId: 'd', lastUsedAt: Number.NaN },
        { id: 'tab:e', sessionId: 'e' },
      ]),
    ).toEqual([
      { id: 'tab:a', sessionId: 'a', lastUsedAt: 1234 },
      { id: 'tab:b', sessionId: 'b' },
      { id: 'tab:c', sessionId: 'c' },
      { id: 'tab:d', sessionId: 'd' },
      { id: 'tab:e', sessionId: 'e' },
    ]);
    // Up to the hard ceiling (20) is restored (legacy 15-tab lists survive the T73 upgrade).
    const many = Array.from({ length: 30 }, (_, i) => ({ id: `tab:s${i}`, sessionId: `s${i}` }));
    expect(normalizeOpenTabs(many)).toHaveLength(HARD_MAX_OPEN_TABS);
    expect(normalizeActiveTabId([t('a'), t('b')], 'tab:b')).toBe('tab:b');
    expect(normalizeActiveTabId([t('a')], 'tab:nope')).toBeNull();
    expect(normalizeActiveTabId([], 'tab:a')).toBeNull();
    expect(normalizeActiveTabId([t('a')], 42)).toBeNull();
  });
});
