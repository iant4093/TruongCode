// T22 + T73 open-tabs model (pure, no DOM/Tauri): auto-managed session tabs,
// active tab, LRU auto-eviction, close fallback, reopen stack, duplicate tabs,
// cycling, overflow caps and bounded persistence.
//
// Tabs are UI navigation only — the runtime owns the displayed/running
// sessions; a tab record is `{ id, sessionId, lastUsedAt? }`: `id` is the
// stable tab identity, `sessionId` the backend session it points at and
// `lastUsedAt` a logical timestamp driving least-recently-used eviction.
// Duplicate tabs share the same sessionId with distinct ids. The model is
// immutable: every helper returns fresh arrays and never mutates its inputs.
//
// T73 automatic management:
//  * Viewing/opening/creating/importing a session auto-opens (or reuses and
//    touches) its tab — callers never add tabs by hand. `syncTabsWithSession`
//    is the auto-open entry point.
//  * `MAX_OPEN_TABS` (8) is the soft cap. Opening a session past the cap
//    auto-closes the least-recently-used **unprotected** tab. Protected tabs
//    are the active tab, running sessions (`runningSessionIds`) and pinned
//    sessions (`pinnedSessionIds`) — they are never chosen while any
//    unprotected tab exists.
//  * If every tab is protected the strip may overflow the soft cap (up to
//    `HARD_MAX_OPEN_TABS` = 20) rather than close a pinned/running/active tab.
//    Only past that hard ceiling does the LRU idle **pinned** tab yield; a
//    running tab and the active tab are still never auto-closed.
//  * User closes (close / close others / close all) are the only closes put on
//    the ⇧⌘T reopen stack. LRU auto-evictions and auto-closed archived tabs are
//    silent: the session remains in the sidebar/Home/Search, and navigating to
//    it again auto-opens a fresh tab.
//  * Array order is the visible tab order (stable while switching); recency is
//    tracked separately in `lastUsedAt`, so switching tabs never reorders the
//    strip. A legacy persisted record without `lastUsedAt` sorts as oldest
//    (array order breaks ties), and the active tab's recency is backfilled when
//    the model first syncs.

/** T73 soft cap: the normal maximum number of auto-managed open tabs. */
export const MAX_AUTO_TABS = 8;
/** Back-compat name used by the T22 preferences/tests: same as `MAX_AUTO_TABS`. */
export const MAX_OPEN_TABS = MAX_AUTO_TABS;
/**
 * T73 hard ceiling for protected overflow. Past this many tabs the oldest
 * idle *pinned* tab becomes evictable, so the strip stays bounded. Running
 * tabs and the active tab are never auto-closed.
 */
export const HARD_MAX_OPEN_TABS = 20;
/** Maximum tabs remembered for "Reopen closed tab" (in-memory stack). */
export const MAX_CLOSED_TABS = 10;
const MAX_TAB_ID_CHARS = 96;
const MAX_SESSION_ID_CHARS = 80;

export interface OpenTab {
  id: string;
  sessionId: string;
  /**
   * T73 logical last-used timestamp (ms). Missing on legacy T22 records; those
   * sort as least-recently-used (array order breaks ties) and get a value the
   * first time they are opened or touched.
   */
  lastUsedAt?: number;
}

/** Resolved tab for rendering (title from the session lists, running/unread/pinned marks). */
export interface TabView {
  id: string;
  sessionId: string;
  title: string;
  active: boolean;
  /** T56/T64/T70: this tab's session owns a running turn (active or hidden). */
  busy: boolean;
  /** T78: a targeted Stop for this tab's running turn is still winding down. */
  stopping?: boolean;
  /** Display-only state from the verified request owner or unread finish. */
  waiting?: 'approval' | 'question';
  failed?: boolean;
  /** T64: the session has an unread/needs-attention mark (hidden finish, T20/T31). */
  unread?: boolean;
  /** T73: the session is pinned (protected from LRU auto-eviction). */
  pinned?: boolean;
}

export interface TabsState {
  tabs: OpenTab[];
  activeTabId: string | null;
}

/** Session ids that must never be auto-closed because the user pinned them. */
export interface TabProtection {
  /** Pinned session ids (sessionUi.pinned). */
  pinnedSessionIds?: Iterable<string>;
  /** Session ids with a running turn (never auto-closed). */
  runningSessionIds?: Iterable<string>;
}

/** Options shared by every auto-managing tab mutation. */
export interface AutoTabOptions extends TabProtection {
  /** Logical clock for last-used order (defaults to `Date.now()`). */
  now?: number;
  /** Soft cap (defaults to `MAX_OPEN_TABS`). */
  maxTabs?: number;
  /** Hard ceiling for protected overflow (defaults to `HARD_MAX_OPEN_TABS`). */
  hardMaxTabs?: number;
}

/** Build a unique tab id for a session (`tab:<session>`, then `~2`, `~3`…). */
export function makeTabId(sessionId: string, existing: readonly OpenTab[]): string {
  const base = `tab:${sessionId}`;
  const ids = new Set(existing.map((tab) => tab.id));
  if (!ids.has(base)) return base;
  let n = 2;
  while (ids.has(`${base}~${n}`)) n += 1;
  return `${base}~${n}`;
}

/** Normalize persisted tab records (objects with non-empty string ids/sessionIds). */
export function normalizeOpenTabs(value: unknown): OpenTab[] {
  if (!Array.isArray(value)) return [];
  const seen = new Set<string>();
  const tabs: OpenTab[] = [];
  for (const entry of value) {
    if (tabs.length >= HARD_MAX_OPEN_TABS) break;
    if (typeof entry !== 'object' || entry === null) continue;
    const record = entry as Record<string, unknown>;
    const id = typeof record.id === 'string' ? record.id.trim() : '';
    const sessionId = typeof record.sessionId === 'string' ? record.sessionId.trim() : '';
    if (id.length === 0 || sessionId.length === 0) continue;
    if (id.length > MAX_TAB_ID_CHARS || sessionId.length > MAX_SESSION_ID_CHARS) continue;
    if (seen.has(id)) continue;
    seen.add(id);
    const tab: OpenTab = { id, sessionId };
    // T73: keep a valid logical recency; malformed values are simply dropped
    // (the record then sorts as a legacy, least-recently-used tab).
    if (
      typeof record.lastUsedAt === 'number' &&
      Number.isFinite(record.lastUsedAt) &&
      record.lastUsedAt >= 0
    ) {
      tab.lastUsedAt = record.lastUsedAt;
    }
    tabs.push(tab);
  }
  return tabs;
}

/** Validate a persisted active tab id against the restored tab list. */
export function normalizeActiveTabId(tabs: readonly OpenTab[], value: unknown): string | null {
  return typeof value === 'string' && tabs.some((tab) => tab.id === value) ? value : null;
}

/** Proof of a confirmed primary view, stored separately from legacy open tabs.
 * A session ID alone cannot identify a root across projects or recreations. */
export interface PreviousTab extends Required<OpenTab> {
  workspaceId: string;
  createdAt: number;
}

export function hasPreviousTab(tabs: readonly OpenTab[], saved: PreviousTab): boolean {
  const matches = tabs.filter(tab => tab.id === saved.id);
  return matches.length === 1 && matches[0]!.sessionId === saved.sessionId &&
    matches[0]!.lastUsedAt === saved.lastUsedAt;
}

export function readPreviousTab(raw: string | null, tabs: readonly OpenTab[]): PreviousTab | undefined {
  if (!raw || raw.length > 1024) return;
  try {
    const { id, sessionId, lastUsedAt, workspaceId, createdAt } = JSON.parse(raw) as PreviousTab;
    if (typeof id !== 'string' || typeof sessionId !== 'string' ||
        typeof workspaceId !== 'string' || !/^[0-9a-f]{64}$/.test(workspaceId) ||
        !Number.isSafeInteger(lastUsedAt) || lastUsedAt <= 0 ||
        !Number.isSafeInteger(createdAt) || createdAt <= 0) return;
    const tab = { id, sessionId, lastUsedAt, workspaceId, createdAt };
    return hasPreviousTab(tabs, tab) ? tab : undefined;
  } catch {
    return;
  }
}

/**
 * T73: the session ids whose turns are running, from the board's single
 * `runningSessionId` (T56/T64) and/or the T70 `runningSessionIds` list. When
 * neither is present but `busy` is set, the displayed session is the runner
 * (the legacy optimistic-send state).
 */
export function runningSessionIdsForTabs(state: {
  busy?: boolean;
  runningSessionId?: string | null;
  runningSessionIds?: readonly string[] | null;
  activeSessionId?: string | null;
}): Set<string> {
  const ids = new Set<string>();
  if (Array.isArray(state.runningSessionIds)) {
    for (const id of state.runningSessionIds) {
      if (typeof id === 'string' && id.trim().length > 0) ids.add(id.trim());
    }
  }
  // The single T56/T64 id only counts while the legacy `busy` flag is not
  // explicitly false (mirrors `runningSessionIdFor`); T70's explicit list above
  // is authoritative on its own so multi-running survives `busy === false`.
  if (
    state.busy !== false &&
    typeof state.runningSessionId === 'string' &&
    state.runningSessionId.trim().length > 0
  ) {
    ids.add(state.runningSessionId.trim());
  }
  if (ids.size === 0 && state.busy === true) {
    const active = typeof state.activeSessionId === 'string' ? state.activeSessionId.trim() : '';
    if (active.length > 0) ids.add(active);
  }
  return ids;
}

type TabActivity = Pick<TabView, 'busy' | 'stopping' | 'waiting' | 'failed' | 'unread'>;

/** Shared by tab chrome, accessible names and delayed previews. */
export function tabActivityLabel(tab: TabActivity) {
  if (tab.busy) {
    if (tab.stopping) return 'Stopping…';
    if (tab.waiting === 'approval') return 'Needs approval';
    if (tab.waiting === 'question') return 'Needs input';
    return 'Turn running';
  }
  if (tab.unread) return tab.failed ? 'Turn failed' : 'Unread';
}

/** Human title attribute for a tab: title plus its state marks. */
export function tabTitleAttribute(
  tab: TabActivity & Pick<TabView, 'title' | 'pinned'>,
): string {
  const marks: string[] = [];
  const label = tabActivityLabel(tab);
  if (label && label !== 'Unread') marks.push(label);
  if (tab.pinned) marks.push('Pinned');
  if (tab.unread) marks.push('Unread');
  return marks.length > 0 ? `${tab.title} · ${marks.join(' · ')}` : tab.title;
}

function idSet(ids: Iterable<string> | undefined): Set<string> {
  const set = new Set<string>();
  if (ids === undefined || ids === null) return set;
  for (const id of ids) {
    if (typeof id === 'string' && id.trim().length > 0) set.add(id.trim());
  }
  return set;
}

function finiteRecency(tab: OpenTab): number | null {
  return typeof tab.lastUsedAt === 'number' && Number.isFinite(tab.lastUsedAt)
    ? tab.lastUsedAt
    : null;
}

/** Logical recency for a tab that is being opened or touched. */
function nextRecency(tabs: readonly OpenTab[], now?: number): number {
  let base = typeof now === 'number' && Number.isFinite(now) ? now : Date.now();
  let max = -Infinity;
  for (const tab of tabs) {
    const value = finiteRecency(tab);
    if (value !== null && value > max) max = value;
  }
  if (max !== -Infinity && max + 1 > base) base = max + 1;
  return base;
}

function clampCap(value: number | undefined, fallback: number): number {
  if (typeof value !== 'number' || !Number.isFinite(value)) return fallback;
  return Math.max(1, Math.floor(value));
}

export interface EvictionCandidateOptions extends TabProtection {
  /** The active tab is never auto-closed. */
  activeTabId?: string | null;
  /**
   * Hard-ceiling fallback: idle pinned tabs become eligible. Running tabs and
   * the active tab are still skipped, and unpinned tabs are preferred.
   */
  allowPinned?: boolean;
}

/**
 * T73: the least-recently-used tab that may be auto-closed, or `null` when
 * every tab is protected. Ties are broken by array order (earliest first), and
 * legacy tabs without `lastUsedAt` sort as oldest. Running sessions and the
 * active tab are never returned; pinned sessions are skipped unless
 * `allowPinned` is set (only used past the hard ceiling).
 */
export function lruEvictionCandidate(
  tabs: readonly OpenTab[],
  options: EvictionCandidateOptions = {},
): OpenTab | null {
  const pinned = idSet(options.pinnedSessionIds);
  const running = idSet(options.runningSessionIds);
  const allowPinned = options.allowPinned === true;
  let candidate: OpenTab | null = null;
  let candidateRecency = Number.NEGATIVE_INFINITY;
  let candidatePinned = false;
  for (const tab of tabs) {
    if (tab.id === options.activeTabId) continue;
    if (running.has(tab.sessionId)) continue;
    const isPinned = pinned.has(tab.sessionId);
    if (isPinned && !allowPinned) continue;
    const recency = finiteRecency(tab) ?? Number.NEGATIVE_INFINITY;
    // Unpinned tabs always win over pinned ones in the hard-ceiling fallback;
    // within a tier the least-recently-used tab goes first (array order ties).
    const better =
      candidate === null ||
      (candidatePinned && !isPinned) ||
      (candidatePinned === isPinned && recency < candidateRecency);
    if (better) {
      candidate = tab;
      candidateRecency = recency;
      candidatePinned = isPinned;
    }
  }
  return candidate;
}

/**
 * T73: enforce the auto-managed caps on a tab list. While over the soft cap,
 * evict LRU unprotected tabs; if none exists and the list is still within the
 * hard ceiling, allow the protected overflow; past the hard ceiling, recycle
 * the LRU idle pinned tab. Running tabs and the active tab are never removed
 * and pinned tabs are never removed below the hard ceiling.
 */
function enforceTabCap(
  tabs: readonly OpenTab[],
  activeTabId: string | null,
  options: AutoTabOptions,
): { tabs: OpenTab[]; evicted: OpenTab[] } {
  const soft = clampCap(options.maxTabs, MAX_OPEN_TABS);
  const hard = Math.max(soft, clampCap(options.hardMaxTabs, HARD_MAX_OPEN_TABS));
  let next = [...tabs];
  const evicted: OpenTab[] = [];
  while (next.length > soft) {
    const protection: EvictionCandidateOptions = {
      activeTabId,
      pinnedSessionIds: options.pinnedSessionIds,
      runningSessionIds: options.runningSessionIds,
    };
    let candidate = lruEvictionCandidate(next, { ...protection, allowPinned: false });
    if (candidate === null && next.length > hard) {
      candidate = lruEvictionCandidate(next, { ...protection, allowPinned: true });
    }
    if (candidate === null) break;
    const index = next.findIndex((tab) => tab.id === candidate.id);
    if (index < 0) break;
    evicted.push(candidate);
    next = [...next.slice(0, index), ...next.slice(index + 1)];
  }
  return { tabs: next, evicted };
}

export interface TabOpenResult extends TabsState {
  /** The tab that is now active for `sessionId` (`null` when the session id is empty). */
  tab: OpenTab | null;
  /** True when a fresh tab record was appended; false when an existing tab was reused. */
  created: boolean;
  /** LRU tabs auto-closed to fit the caps (never user-closed; not pushed to the reopen stack). */
  evicted: OpenTab[];
}

/**
 * T73 core auto-open: make `sessionId` the active tab. When the active tab
 * already points at the session it stays (duplicates keep working) and only a
 * missing legacy recency is backfilled; otherwise an existing tab for the
 * session is activated and touched, or a new tab is appended. Appending runs
 * the LRU eviction policy above.
 */
function openSessionTabAuto(
  tabs: readonly OpenTab[],
  activeTabId: string | null,
  sessionId: string | null,
  options: AutoTabOptions = {},
): TabOpenResult {
  if (sessionId === null || sessionId.trim().length === 0) {
    return { tabs: [...tabs], activeTabId: null, tab: null, created: false, evicted: [] };
  }
  const key = sessionId.trim();
  const current = tabs.find((tab) => tab.id === activeTabId);
  if (current && current.sessionId === key) {
    if (finiteRecency(current) !== null) {
      return { tabs: [...tabs], activeTabId, tab: current, created: false, evicted: [] };
    }
    // Legacy T22 record: backfill the active tab as most-recently-used once.
    const recency = nextRecency(tabs, options.now);
    const touched = tabs.map((tab) =>
      tab.id === current.id ? { ...tab, lastUsedAt: recency } : tab,
    );
    return {
      tabs: touched,
      activeTabId,
      tab: touched.find((tab) => tab.id === current.id) ?? current,
      created: false,
      evicted: [],
    };
  }
  const recency = nextRecency(tabs, options.now);
  const existing = tabs.find((tab) => tab.sessionId === key);
  if (existing) {
    const touched = tabs.map((tab) =>
      tab.id === existing.id ? { ...tab, lastUsedAt: recency } : tab,
    );
    return {
      tabs: touched,
      activeTabId: existing.id,
      tab: touched.find((tab) => tab.id === existing.id) ?? existing,
      created: false,
      evicted: [],
    };
  }
  const added: OpenTab = { id: makeTabId(key, tabs), sessionId: key, lastUsedAt: recency };
  const capped = enforceTabCap([...tabs, added], added.id, options);
  return {
    tabs: capped.tabs,
    activeTabId: added.id,
    tab: added,
    created: true,
    evicted: capped.evicted,
  };
}

/**
 * T73: keep the tab model in step with the live active session. Every route
 * that displays a session (sidebar, Home, Search, palette, new session, fork,
 * import, cross-workspace open, first-send adoption) ends here via App's sync
 * effect, so tabs open/reuse automatically:
 *  * a tab matching the active session stays active (duplicate tabs work);
 *  * an existing tab for the session is activated and touched;
 *  * otherwise a new tab is appended and LRU-evicted to the caps.
 * A null session (Home / new-thread draft) clears `activeTabId` and keeps the
 * open tabs — drafts never get a tab until a real session exists.
 */
export function syncTabsWithSession(
  tabs: readonly OpenTab[],
  activeTabId: string | null,
  sessionId: string | null,
  options: AutoTabOptions = {},
): TabsState {
  const result = openSessionTabAuto(tabs, activeTabId, sessionId, options);
  // Preserve the original array reference on a no-op so callers can cheaply
  // detect "nothing changed" (the App sync effect relies on this).
  const unchanged =
    result.tabs.length === tabs.length && result.tabs.every((tab, index) => tab === tabs[index]);
  return { tabs: unchanged ? (tabs as OpenTab[]) : result.tabs, activeTabId: result.activeTabId };
}

/** Explicitly open a session as a tab (same auto-managing policy as sync). */
export function openSessionTab(
  tabs: readonly OpenTab[],
  activeTabId: string | null,
  sessionId: string,
  options: AutoTabOptions = {},
): TabOpenResult {
  return openSessionTabAuto(tabs, activeTabId, sessionId, options);
}

/**
 * Activate a tab by id and mark it most-recently-used. Unknown ids are
 * ignored (the input tabs array is returned as-is inside a fresh state).
 */
export function activateTab(
  tabs: readonly OpenTab[],
  activeTabId: string | null,
  tabId: string,
  options: { now?: number } = {},
): TabsState {
  const index = tabs.findIndex((tab) => tab.id === tabId);
  if (index < 0) return { tabs: [...tabs], activeTabId };
  const recency = nextRecency(tabs, options.now);
  const next = tabs.map((tab, i) => (i === index ? { ...tab, lastUsedAt: recency } : tab));
  return { tabs: next, activeTabId: tabId };
}

export interface CloseTabResult extends TabsState {
  /** The closed tab record, or null when the id was unknown. */
  closed: OpenTab | null;
  /** Session the caller should switch to next (active-tab close), else null. */
  nextSessionId: string | null;
}

/**
 * Close a tab. Closing the active tab picks the neighbour (right, else left),
 * marks it most-recently-used and reports its session; closing the last active
 * tab yields no active tab (`activeTabId: null`, `nextSessionId: null`) so the
 * caller can land on Home.
 */
export function closeTabRecord(
  tabs: readonly OpenTab[],
  activeTabId: string | null,
  tabId: string,
  options: { now?: number } = {},
): CloseTabResult {
  const index = tabs.findIndex((tab) => tab.id === tabId);
  if (index < 0) {
    return { tabs: [...tabs], activeTabId, closed: null, nextSessionId: null };
  }
  const closed = tabs[index]!;
  const remaining = tabs.filter((tab) => tab.id !== tabId);
  if (tabId !== activeTabId) {
    return { tabs: remaining, activeTabId, closed, nextSessionId: null };
  }
  const next = remaining[Math.min(index, remaining.length - 1)] ?? null;
  if (next === null) {
    return {
      tabs: remaining,
      activeTabId: null,
      closed,
      nextSessionId: null,
    };
  }
  // The neighbour becomes active: touch its recency so closing the active tab
  // does not leave it looking like the least-recently-used tab.
  const recency = nextRecency(remaining, options.now);
  const touched = remaining.map((tab) =>
    tab.id === next.id ? { ...tab, lastUsedAt: recency } : tab,
  );
  return {
    tabs: touched,
    activeTabId: next.id,
    closed,
    nextSessionId: next.sessionId,
  };
}

/** Permanently deleted sessions must disappear from both tab lists, including duplicates. */
export function excludeSessionTabs(tabs: readonly OpenTab[], removed: ReadonlySet<string>): OpenTab[] {
  return tabs.filter((tab) => !removed.has(tab.sessionId));
}

/** A bounded, in-memory snapshot shared by every view in a batch close. */
export type TabOrder = readonly Pick<OpenTab, 'id' | 'sessionId'>[];

// A close can remove several adjacent views at once. Find the nearest
// surviving views on each side, including duplicates of the same chat.
// If the user reversed them, preserve their order and use the old index.
function reopenIndex(tabs: TabOrder, closed: OpenTab, order?: TabOrder): number {
  if (!order) return tabs.length;
  const index = order.findIndex(tab => tab.id === closed.id && tab.sessionId === closed.sessionId);
  if (index < 0) return tabs.length;
  const neighbor = (step: 1 | -1) => {
    for (let i = index + step; i >= 0 && i < order.length; i += step) {
      const old = order[i]!;
      const live = tabs.findIndex(tab => tab.id === old.id && tab.sessionId === old.sessionId);
      if (live >= 0) return live;
    }
    return -1;
  };
  const left = neighbor(-1);
  const right = neighbor(1);
  if (left < 0 && right >= 0) return right;
  if (left >= 0 && right < 0) return left + 1;
  if (left >= 0 && right > left) return Math.max(left + 1, Math.min(index, right));
  return Math.min(index, tabs.length);
}

export interface ReopenTabResult extends TabsState {
  restored: OpenTab | null;
  /** LRU tabs auto-closed to fit the caps when the reopened tab was added. */
  evicted: OpenTab[];
}

/**
 * Reopen a user-closed tab record (⇧⌘T). Unknown/empty input is a no-op.
 * Reuses the same tab id when free, else mints a new one; the reopened tab is
 * placed in its former slot when known, otherwise appended. It becomes
 * active and most recently used. The usual auto caps apply
 * (LRU unprotected tabs are evicted; protected ones are not).
 */
export function reopenTab(
  tabs: readonly OpenTab[],
  activeTabId: string | null,
  closed: OpenTab | null,
  options: AutoTabOptions & { originalOrder?: TabOrder } = {},
): ReopenTabResult {
  if (closed === null) {
    return { tabs: [...tabs], activeTabId, restored: null, evicted: [] };
  }
  const recency = nextRecency(tabs, options.now);
  const existing = tabs.find((tab) => tab.id === closed.id);
  if (existing?.sessionId === closed.sessionId) {
    const touched = tabs.map((tab) =>
      tab.id === existing.id ? { ...tab, lastUsedAt: recency } : tab,
    );
    const restored = touched.find((tab) => tab.id === existing.id) ?? existing;
    return { tabs: touched, activeTabId: existing.id, restored, evicted: [] };
  }
  const id = !existing && closed.id.length > 0 ? closed.id : makeTabId(closed.sessionId, tabs);
  const record: OpenTab = { id, sessionId: closed.sessionId, lastUsedAt: recency };
  const ordered = [...tabs];
  ordered.splice(reopenIndex(tabs, closed, options.originalOrder), 0, record);
  const capped = enforceTabCap(ordered, record.id, options);
  if (!capped.tabs.some((tab) => tab.id === record.id)) {
    return { tabs: [...tabs], activeTabId, restored: null, evicted: [] };
  }
  return {
    tabs: capped.tabs,
    activeTabId: record.id,
    restored: record,
    evicted: capped.evicted,
  };
}

export interface DuplicateTabResult extends TabsState {
  duplicated: OpenTab | null;
  /** LRU tabs auto-closed to fit the caps when the duplicate was inserted. */
  evicted: OpenTab[];
}

/**
 * Duplicate a tab: a new record pointing at the same session, placed directly
 * after its source and made active (no extra backend session is created). The
 * source is touched; the T73 auto caps apply.
 */
export function duplicateTab(
  tabs: readonly OpenTab[],
  activeTabId: string | null,
  tabId: string,
  options: AutoTabOptions = {},
): DuplicateTabResult {
  const index = tabs.findIndex((tab) => tab.id === tabId);
  if (index < 0) return { tabs: [...tabs], activeTabId, duplicated: null, evicted: [] };
  const recency = nextRecency(tabs, options.now);
  const source = tabs[index]!;
  const touchedSource: OpenTab = { ...source, lastUsedAt: recency };
  const record: OpenTab = {
    id: makeTabId(source.sessionId, tabs),
    sessionId: source.sessionId,
    lastUsedAt: recency + 1,
  };
  const withDuplicate = [
    ...tabs.slice(0, index),
    touchedSource,
    record,
    ...tabs.slice(index + 1),
  ];
  const capped = enforceTabCap(withDuplicate, record.id, options);
  if (!capped.tabs.some((tab) => tab.id === record.id)) {
    return { tabs: [...tabs], activeTabId, duplicated: null, evicted: [] };
  }
  return {
    tabs: capped.tabs,
    activeTabId: record.id,
    duplicated: record,
    evicted: capped.evicted,
  };
}

/** Cycle to the next (+1) or previous (-1) tab, wrapping; null when no tabs. */
export function cycleTab(
  tabs: readonly OpenTab[],
  activeTabId: string | null,
  delta: 1 | -1,
): string | null {
  if (tabs.length === 0) return null;
  const index = tabs.findIndex((tab) => tab.id === activeTabId);
  const current = index < 0 ? (delta === 1 ? -1 : 0) : index;
  return tabs[(current + delta + tabs.length) % tabs.length]!.id;
}

/** Tab selected by ⌘1…⌘9: zero-based `index`, or null when out of range. */
export function tabAt(tabs: readonly OpenTab[], index: number): OpenTab | null {
  return Number.isInteger(index) && index >= 0 && index < tabs.length ? tabs[index]! : null;
}

/** Close every tab except `keepId`; the kept tab becomes active and is touched. */
export function closeOtherTabs(
  tabs: readonly OpenTab[],
  activeTabId: string | null,
  keepId: string,
  options: { now?: number } = {},
): { state: TabsState; closed: OpenTab[] } {
  const keep = tabs.find((tab) => tab.id === keepId);
  if (!keep) return { state: { tabs: [...tabs], activeTabId }, closed: [] };
  const recency = nextRecency(tabs, options.now);
  return {
    state: { tabs: [{ ...keep, lastUsedAt: recency }], activeTabId: keep.id },
    closed: tabs.filter((tab) => tab.id !== keepId),
  };
}

/** Close every tab (records returned in order; caller picks the reopen order). */
export function closeAllTabs(tabs: readonly OpenTab[]): { state: TabsState; closed: OpenTab[] } {
  return { state: { tabs: [], activeTabId: null }, closed: [...tabs] };
}

export interface PruneTabsResult {
  tabs: OpenTab[];
  closed: OpenTab[];
}

/**
 * T73: auto-close tabs that no longer belong in the strip (archived sessions)
 * while keeping the displayed session's tab and any tab the predicate keeps
 * protected. The removed records are auto-closes — they do not go on the
 * reopen stack, and their active tab id is the caller's to re-point.
 */
export function pruneTabs(
  tabs: readonly OpenTab[],
  keepSessionId: string | null,
  shouldClose: (sessionId: string) => boolean,
): PruneTabsResult {
  const closed: OpenTab[] = [];
  const kept: OpenTab[] = [];
  for (const tab of tabs) {
    if (tab.sessionId !== keepSessionId && shouldClose(tab.sessionId)) closed.push(tab);
    else kept.push(tab);
  }
  return { tabs: closed.length === 0 ? [...tabs] : kept, closed };
}
