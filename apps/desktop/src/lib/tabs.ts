// T22 open-tabs model (pure, no DOM/Tauri): session tabs, active tab, close
// fallback, reopen stack, duplicate tabs, cycling, overflow cap and bounded
// persistence. Tabs are UI navigation only — the runtime still has one active
// session; background streaming is not implied.
//
// A tab record is `{ id, sessionId }`: `id` is the stable tab identity and
// `sessionId` the backend session it points at. Duplicate tabs share the same
// sessionId with distinct ids. The model is immutable: every helper returns
// fresh arrays and never mutates its inputs.

export const MAX_OPEN_TABS = 15;
/** Maximum tabs remembered for "Reopen closed tab" (in-memory stack). */
export const MAX_CLOSED_TABS = 10;
const MAX_TAB_ID_CHARS = 96;
const MAX_SESSION_ID_CHARS = 80;

export interface OpenTab {
  id: string;
  sessionId: string;
}

/** Resolved tab for rendering (title from the session lists, running/unread marks). */
export interface TabView {
  id: string;
  sessionId: string;
  title: string;
  active: boolean;
  /** T56/T64: this tab's session owns the running turn (active or hidden). */
  busy: boolean;
  /** T64: the session has an unread/needs-attention mark (hidden finish, T20/T31). */
  unread?: boolean;
}

export interface TabsState {
  tabs: OpenTab[];
  activeTabId: string | null;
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
    if (tabs.length >= MAX_OPEN_TABS) break;
    if (typeof entry !== 'object' || entry === null) continue;
    const record = entry as Record<string, unknown>;
    const id = typeof record.id === 'string' ? record.id.trim() : '';
    const sessionId = typeof record.sessionId === 'string' ? record.sessionId.trim() : '';
    if (id.length === 0 || sessionId.length === 0) continue;
    if (id.length > MAX_TAB_ID_CHARS || sessionId.length > MAX_SESSION_ID_CHARS) continue;
    if (seen.has(id)) continue;
    seen.add(id);
    tabs.push({ id, sessionId });
  }
  return tabs;
}

/** Validate a persisted active tab id against the restored tab list. */
export function normalizeActiveTabId(tabs: readonly OpenTab[], value: unknown): string | null {
  return typeof value === 'string' && tabs.some((tab) => tab.id === value) ? value : null;
}

/**
 * Keep the tab model in step with the active backend session: when the active
 * tab already points at `sessionId` leave it (so duplicate tabs work); else
 * activate an existing tab for that session, or append a new one (capped).
 */
export function syncTabsWithSession(
  tabs: readonly OpenTab[],
  activeTabId: string | null,
  sessionId: string | null,
): TabsState {
  if (sessionId === null) {
    return { tabs: [...tabs], activeTabId: null };
  }
  const current = tabs.find((tab) => tab.id === activeTabId);
  if (current && current.sessionId === sessionId) {
    return { tabs: [...tabs], activeTabId };
  }
  const existing = tabs.find((tab) => tab.sessionId === sessionId);
  if (existing) return { tabs: [...tabs], activeTabId: existing.id };
  if (tabs.length >= MAX_OPEN_TABS) {
    // At the cap: drop the oldest non-active tab to make room for the session
    // the user just explicitly opened; otherwise leave the model unchanged.
    if (tabs.length === 0) return { tabs: [], activeTabId: null };
    const next = tabs.slice(1);
    const added: OpenTab = { id: makeTabId(sessionId, next), sessionId };
    return { tabs: [...next, added], activeTabId: added.id };
  }
  const added: OpenTab = { id: makeTabId(sessionId, tabs), sessionId };
  return { tabs: [...tabs, added], activeTabId: added.id };
}

/** Explicitly open a session as a tab: reuse an existing tab for it, else add. */
export function openSessionTab(
  tabs: readonly OpenTab[],
  _activeTabId: string | null,
  sessionId: string,
): TabsState {
  const existing = tabs.find((tab) => tab.sessionId === sessionId);
  if (existing) return { tabs: [...tabs], activeTabId: existing.id };
  if (tabs.length >= MAX_OPEN_TABS) {
    const next = tabs.slice(1);
    const added: OpenTab = { id: makeTabId(sessionId, next), sessionId };
    return { tabs: [...next, added], activeTabId: added.id };
  }
  const added: OpenTab = { id: makeTabId(sessionId, tabs), sessionId };
  return { tabs: [...tabs, added], activeTabId: added.id };
}

/** Activate a tab by id; unknown ids are ignored. */
export function activateTab(
  tabs: readonly OpenTab[],
  activeTabId: string | null,
  tabId: string,
): TabsState {
  return tabs.some((tab) => tab.id === tabId)
    ? { tabs: [...tabs], activeTabId: tabId }
    : { tabs: [...tabs], activeTabId };
}

export interface CloseTabResult extends TabsState {
  /** The closed tab record, or null when the id was unknown. */
  closed: OpenTab | null;
  /** Session the caller should switch to next (active-tab close), else null. */
  nextSessionId: string | null;
}

/**
 * Close a tab. Closing the active tab picks the neighbour (right, else left)
 * and reports its session; closing the last active tab yields no active tab
 * (`activeTabId: null`, `nextSessionId: null`) so the caller can land on Home.
 */
export function closeTabRecord(
  tabs: readonly OpenTab[],
  activeTabId: string | null,
  tabId: string,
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
  return {
    tabs: remaining,
    activeTabId: next?.id ?? null,
    closed,
    nextSessionId: next?.sessionId ?? null,
  };
}

export interface ReopenTabResult extends TabsState {
  restored: OpenTab | null;
}

/**
 * Reopen a closed tab record. Unknown/empty input is a no-op. Reuses the same
 * tab id when free, else mints a new one; caps the open list and makes the
 * reopened tab active.
 */
export function reopenTab(
  tabs: readonly OpenTab[],
  activeTabId: string | null,
  closed: OpenTab | null,
  maxTabs: number = MAX_OPEN_TABS,
): ReopenTabResult {
  if (closed === null) return { tabs: [...tabs], activeTabId, restored: null };
  const cap = Math.max(1, Math.min(maxTabs, MAX_OPEN_TABS));
  const existing = tabs.find((tab) => tab.id === closed.id);
  if (existing) return { tabs: [...tabs], activeTabId: existing.id, restored: existing };
  const record: OpenTab = {
    id: tabs.some((tab) => tab.id === closed.id) ? makeTabId(closed.sessionId, tabs) : closed.id,
    sessionId: closed.sessionId,
  };
  let next = [...tabs, record];
  if (next.length > cap) next = next.slice(next.length - cap);
  if (!next.some((tab) => tab.id === record.id)) {
    // The new record itself was trimmed (e.g. a tiny test cap): it cannot open.
    return { tabs: [...tabs], activeTabId, restored: null };
  }
  return { tabs: next, activeTabId: record.id, restored: record };
}

export interface DuplicateTabResult extends TabsState {
  duplicated: OpenTab | null;
}

/**
 * Duplicate a tab: a new record pointing at the same session, placed directly
 * after its source and made active (no extra backend session is created).
 */
export function duplicateTab(
  tabs: readonly OpenTab[],
  activeTabId: string | null,
  tabId: string,
  maxTabs: number = MAX_OPEN_TABS,
): DuplicateTabResult {
  const index = tabs.findIndex((tab) => tab.id === tabId);
  if (index < 0) return { tabs: [...tabs], activeTabId, duplicated: null };
  const cap = Math.max(1, Math.min(maxTabs, MAX_OPEN_TABS));
  const source = tabs[index]!;
  const record: OpenTab = { id: makeTabId(source.sessionId, tabs), sessionId: source.sessionId };
  let next = [...tabs.slice(0, index + 1), record, ...tabs.slice(index + 1)];
  if (next.length > cap) {
    // Drop tabs from the end that are not the duplicate/source when possible.
    const removable = next.findIndex((tab, i) => i !== index && tab.id !== record.id);
    if (removable >= 0) {
      next = next.filter((_, i) => i !== removable);
    } else {
      next = next.slice(0, cap);
    }
  }
  return next.some((tab) => tab.id === record.id)
    ? { tabs: next, activeTabId: record.id, duplicated: record }
    : { tabs: [...tabs], activeTabId, duplicated: null };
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

/** Close every tab except `keepId`; the kept tab becomes active. */
export function closeOtherTabs(
  tabs: readonly OpenTab[],
  _activeTabId: string | null,
  keepId: string,
): { state: TabsState; closed: OpenTab[] } {
  const keep = tabs.find((tab) => tab.id === keepId);
  if (!keep) return { state: { tabs: [...tabs], activeTabId: _activeTabId }, closed: [] };
  return {
    state: { tabs: [keep], activeTabId: keep.id },
    closed: tabs.filter((tab) => tab.id !== keepId),
  };
}

/** Close every tab (records returned in order; caller picks the reopen order). */
export function closeAllTabs(tabs: readonly OpenTab[]): { state: TabsState; closed: OpenTab[] } {
  return { state: { tabs: [], activeTabId: null }, closed: [...tabs] };
}
