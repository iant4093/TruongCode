// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import { CLOSED_TABS_KEY, closedWorkspaceId } from '../lib/closedTabHistory';
import { loadDrafts, saveDrafts } from '../lib/drafts';
import { loadQueueStore, saveQueueStore } from '../lib/followups';
import { defaultPreferences, loadPreferences, savePreferences } from '../lib/preferences';
import { emptySessionUiState, saveSessionState } from '../lib/sessionState';
import { NOW, session, snapshot } from './fixtures';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));

const chat = (number: number) => session({
  id: '10000000-1000-4000-8000-' + String(number).padStart(12, '0'), title: 'Untitled',
});
const [active, first, second, open, queued, drafted, pinned, plain, archived, foreign, missing] =
  Array.from({ length: 11 }, (_, index) => chat(index + 1));
const tab = (id: string, sessionId: string) => ({ id, sessionId });
const originalScroll = Element.prototype.scrollIntoView;
let root: Root;
let container: HTMLDivElement;
const visible = (id: string) => container.querySelector('.session-row[data-session-id="' + id + '"]') !== null;
const savedViews = () => loadPreferences().openTabs.map((view) => view.id);
const pruneCalls = () => invoke.mock.calls.filter(([name]) => name === 'prune_empty_sessions');

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  Element.prototype.scrollIntoView = vi.fn();
  localStorage.clear();
  invoke.mockReset();
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  Element.prototype.scrollIntoView = originalScroll;
  localStorage.clear();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  expect(invoke.mock.calls.filter(([name]) => ['send_prompt', 'new_session', 'cancel_turn'].includes(name))).toEqual([]);
});

async function mount(
  list: Promise<string[]> | string[],
  options: { running?: string[]; archives?: Promise<Record<string, boolean>> } = {},
) {
  const running = options.running ?? [];
  const sessions = [active, first, second, open, queued, drafted, pinned, plain, archived];
  invoke.mockImplementation(async (name) => {
    switch (name) {
      case 'bootstrap': return snapshot({
        session: active, sessions, busy: false,
        running_session_ids: running, running_session_id: running[0] ?? null,
      });
      case 'get_session_archives': return options.archives ?? {};
      case 'get_home_overview': return { workspace_path: '/work/demo', projects: [], sessions: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_empty_sessions': return list;
      case 'list_projects': case 'pending_questions': case 'pending_secret_requests':
      case 'prune_empty_sessions': return [];
      default: throw new Error('Unexpected command ' + name);
    }
  });
  await act(async () => root.render(createElement(App)));
}

it('retains every background turn, open view, parked draft, queue and pin on first render', async () => {
  const drafts = { ['session:' + drafted.id]: 'Unsent draft' };
  const queues = { ['session:' + queued.id]: [{ id: 'pending', text: 'Unsent follow-up', createdAt: NOW }] };
  savePreferences({ ...defaultPreferences(), openTabs: [tab('saved', open.id), tab('here', active.id)], activeTabId: 'here' });
  saveSessionState({ ...emptySessionUiState(), pinned: [pinned.id], archived: [archived.id] });
  expect(saveDrafts(drafts)).toBe(true);
  expect(saveQueueStore(queues)).toBe(true);
  const kept = [active, first, second, open, queued, drafted, pinned].map(({ id }) => id);
  await mount([...kept, plain.id], { running: [first.id, second.id] });
  expect(pruneCalls()).toHaveLength(1);
  const { keepIds } = pruneCalls()[0][1] as { keepIds: string[] };
  expect(keepIds.sort()).toEqual([...kept, archived.id].sort());
  for (const id of kept) expect(visible(id), id).toBe(true);
  expect(visible(plain.id)).toBe(false);
  expect(savedViews()).toContain('saved');
  expect(loadDrafts()).toEqual(drafts);
  expect(loadQueueStore()).toEqual(queues);
});

it('waits for global empty metadata before discarding unknown tabs beyond Home’s limit', async () => {
  let resolve!: (ids: string[]) => void;
  const listing = new Promise<string[]>((done) => { resolve = done; });
  const parked = chat(12).id;
  const waiting = chat(13).id;
  saveDrafts({ ['session:' + parked]: 'Local only' });
  saveQueueStore({ ['session:' + waiting]: [{ id: 'held', text: 'Queued', createdAt: NOW }] });
  savePreferences({
    ...defaultPreferences(), activeTabId: 'here',
    openTabs: [
      tab('foreign', foreign.id), tab('parked', parked), tab('waiting', waiting),
      tab('gone', missing.id), tab('here', active.id),
    ],
  });
  await mount(listing);
  expect(savedViews()).toEqual(['foreign', 'parked', 'waiting', 'gone', 'here']);
  expect(pruneCalls()[0][1].keepIds).toContain(foreign.id);
  await act(async () => resolve([foreign.id, plain.id]));
  expect(savedViews()).toEqual(['foreign', 'parked', 'waiting', 'here']);
  expect(visible(plain.id)).toBe(false);
});

it('updates visibility on the last duplicate closing and takes a live keep list after archive sync', async () => {
  let resolve!: (rows: Record<string, boolean>) => void;
  const archives = new Promise<Record<string, boolean>>((done) => { resolve = done; });
  savePreferences({
    ...defaultPreferences(), activeTabId: 'here',
    openTabs: [tab('original', open.id), tab('copy', open.id), tab('here', active.id)],
  });
  await mount([open.id], { archives });
  expect(pruneCalls()).toHaveLength(0);
  const close = (id: string) => act(async () => {
    const view = container.querySelector('[role=tab][data-tab-id="' + id + '"]')!;
    view.dispatchEvent(new MouseEvent('auxclick', { bubbles: true, button: 1 }));
  });
  await close('original');
  expect(visible(open.id)).toBe(true);
  await close('copy');
  expect(visible(open.id)).toBe(false);
  await act(async () => resolve({ [archived.id]: true }));
  expect(pruneCalls()).toEqual([['prune_empty_sessions', {
    keepIds: [active.id, archived.id], expectedWorkspace: '/work/demo',
  }]]);
});

const elsewhere = '/work/elsewhere';
const owner = { id: foreign.id, workspace_path: elsewhere, created_at: foreign.created_at };
const savedTabs = [
  tab('here', active.id), tab('older', foreign.id), tab('third', first.id), tab('copy', foreign.id),
];
const lookups = () => invoke.mock.calls.filter(([cmd]) => cmd === 'closed_chat_owners');
const loads = () => invoke.mock.calls.filter(([cmd]) => cmd === 'load_session' || cmd === 'open_session_anywhere');

async function restoreTabs(options: {
  layout?: 'side' | 'top' | 'inbox';
  owners?: Promise<unknown> | unknown[] | ((ids: string[]) => unknown);
  empty?: Promise<string[]>;
  missingTab?: boolean;
  refusal?: string;
} = {}) {
  const sessions = [active, first];
  const openTabs = options.missingTab ? [...savedTabs, tab('gone', missing.id)] : savedTabs;
  savePreferences({ ...defaultPreferences(), interfaceLayout: options.layout ?? 'side', openTabs, activeTabId: 'here' });
  saveSessionState({ ...emptySessionUiState(), unread: [foreign.id] });
  const overview = {
    workspace_path: '/work/demo',
    projects: [
      { path: '/work/demo', name: 'demo', session_count: 2, updated_at: NOW },
      { path: elsewhere, name: 'remote', session_count: 199, updated_at: NOW },
    ],
    sessions: [
      ...sessions.map(s => ({ ...s, workspace_path: '/work/demo' })),
      ...Array.from({ length: 198 }, (_, n) => ({ ...chat(n + 100), workspace_path: elsewhere })),
    ],
  };
  invoke.mockImplementation(async (cmd, args) => {
    switch (cmd) {
      case 'bootstrap': return snapshot({ session: active, sessions });
      case 'get_home_overview': return overview;
      case 'get_session_archives': return {};
      case 'list_empty_sessions': return options.empty ?? [];
      case 'closed_chat_owners':
        return typeof options.owners === 'function' ? options.owners(args.sessionIds) : options.owners ?? [owner];
      case 'load_session': return snapshot({ session: sessions.find(s => s.id === args.sessionId)!, sessions });
      case 'open_session_anywhere':
        if (options.refusal) throw Error(options.refusal);
        return snapshot({ workspace_path: elsewhere, session: foreign, sessions: [foreign] });
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_projects': return overview.projects;
      case 'pending_questions': case 'pending_secret_requests': case 'prune_empty_sessions': return [];
      default: throw Error('Unexpected ' + cmd);
    }
  });
  await act(async () => root.render(createElement(App)));
}

async function selectSlot(key: string) {
  const editor = container.querySelector<HTMLTextAreaElement>('.composer-input')!;
  await act(async () => {
    editor.focus();
    editor.dispatchEvent(new KeyboardEvent('keydown', {
      bubbles: true, cancelable: true, ctrlKey: true, code: 'Digit' + key, key,
    }));
  });
}

it.each(['side', 'top', 'inbox'] as const)('keeps older duplicate views in place after a delayed Home refresh in %s', async layout => {
  let ready!: (value: string[]) => void;
  const empty = new Promise<string[]>(resolve => { ready = resolve; });
  await restoreTabs({ layout, empty, missingTab: true });
  expect(lookups()).toEqual([]);
  expect(savedViews()).toEqual(['here', 'older', 'third', 'copy', 'gone']);
  await act(async () => ready([]));
  expect(lookups()).toEqual([['closed_chat_owners', { sessionIds: [foreign.id, missing.id] }]]);
  expect(invoke.mock.calls.filter(([cmd]) => cmd === 'get_home_overview')).toHaveLength(1);
  expect(savedViews()).toEqual(['here', 'older', 'third', 'copy']);
  expect(loads()).toEqual([]);
  await selectSlot('2');
  if (layout === 'inbox') {
    // The owner-only lookup cannot supply an Inbox title or authorize a switch.
    expect(loads()).toEqual([]);
    await selectSlot('3');
    expect(loads().map(([, args]) => args.sessionId)).toEqual([first.id]);
  } else {
    expect(loads()).toEqual([['open_session_anywhere', { sessionId: foreign.id }]]);
    expect(loadPreferences().activeTabId).toBe('older');
  }
});

it.each(['pin', 'archive', 'draft', 'queue', 'changed slots', 'unmount'])(
  'rechecks the live view before accepting a late absence after %s', async change => {
    let finish!: (rows: unknown[]) => void;
    await restoreTabs({ owners: new Promise(resolve => { finish = resolve; }) });
    expect(lookups()).toHaveLength(1);
    if (change === 'pin') saveSessionState({ ...emptySessionUiState(), pinned: [foreign.id] });
    if (change === 'archive') saveSessionState({ ...emptySessionUiState(), archived: [foreign.id] });
    if (change === 'draft') saveDrafts({ ['session:' + foreign.id]: 'Parked' });
    if (change === 'queue') saveQueueStore({ ['session:' + foreign.id]: [{ id: 'q', text: 'Queued', createdAt: NOW }] });
    if (change === 'changed slots') savePreferences({ ...loadPreferences(), openTabs: [...savedTabs].reverse() });
    if (change === 'unmount') act(() => root.render(null));
    const expected = savedViews();
    await act(async () => finish([]));
    expect(savedViews()).toEqual(expected);
    expect(loads()).toEqual([]);
  });

it.each(['busy', 'missing'])('treats only an explicit deletion as a missing tab on rejected switch (%s)', async cause => {
  const refusal = cause === 'busy' ? 'another workspace operation is in progress' : 'session `' + foreign.id + '` was not found';
  await restoreTabs({ refusal });
  await selectSlot('2');
  expect(loads()).toEqual([['open_session_anywhere', { sessionId: foreign.id }]]);
  expect(savedViews()).toEqual(cause === 'busy' ? ['here', 'older', 'third', 'copy'] : ['here', 'third', 'copy']);
  expect(loadPreferences().activeTabId).toBe('here');
  expect(document.activeElement).toBe(container.querySelector('.composer-input'));
});

it('leaves both views parked if a new project takes over before the old owner reply', async () => {
  let finish!: (rows: unknown[]) => void;
  await restoreTabs({ owners: new Promise(resolve => { finish = resolve; }) });
  expect(lookups()).toHaveLength(1);
  await selectSlot('2');
  const before = document.activeElement;
  expect(loadPreferences().activeTabId).toBe('older');
  await act(async () => finish([]));
  expect(loadPreferences().activeTabId).toBe('older');
  expect(savedViews()).toEqual(['here', 'older', 'third', 'copy']);
  expect(loads()).toHaveLength(1);
  expect(document.activeElement).toBe(before);
});

it('preserves the exact remaining alias after the original view closes during verification', async () => {
  let finish!: (rows: unknown[]) => void;
  await restoreTabs({ owners: new Promise(resolve => { finish = resolve; }) });
  expect(lookups()).toHaveLength(1);
  const view = container.querySelector('[role=tab][data-tab-id="older"]')!;
  await act(async () => { view.dispatchEvent(new MouseEvent('auxclick', { bubbles: true, button: 1 })); });
  expect(savedViews()).toEqual(['here', 'third', 'copy']);
  await act(async () => finish([]));
  expect(savedViews()).toEqual(['here', 'third', 'copy']);
  expect(loads()).toEqual([]);
});

it.each(['protected', 'failed'])('skips owner lookups for a %s empty session result', async kind => {
  let settle!: () => void;
  const empty = new Promise<string[]>((resolve, reject) => {
    settle = () => kind === 'failed' ? reject(Error('Unavailable')) : resolve([foreign.id]);
  });
  await restoreTabs({ empty });
  await act(async () => settle());
  expect(lookups()).toEqual([]);
  expect(savedViews()).toEqual(['here', 'older', 'third', 'copy']);
  expect(loads()).toEqual([]);
});

async function saveClosedCopy() {
  vi.spyOn(Date, 'now').mockReturnValue(NOW);
  const workspaceId = await closedWorkspaceId(elsewhere);
  expect(workspaceId).toBeTruthy();
  localStorage.setItem(CLOSED_TABS_KEY, JSON.stringify([{
    id: 'tab:' + foreign.id + '~3', sessionId: foreign.id, createdAt: foreign.created_at, closedAt: NOW, workspaceId,
  }]));
  const digests = vi.spyOn(crypto.subtle, 'digest');
  return async () => {
    await act(async () => { await Promise.all(digests.mock.results.map(result => result.value)); });
    const menu = container.querySelector<HTMLButtonElement>('.session-tabs-menu-trigger')!;
    await act(async () => menu.click());
    const reopen = [...container.querySelectorAll<HTMLButtonElement>('.session-tabs-menu-item')]
      .find(item => item.textContent?.trim() === 'Reopen closed tab')!;
    await act(async () => menu.click());
    return !reopen.disabled;
  };
}

async function historyRows() {
  // Ctrl+H deliberately requests a fresh Home overview.
  const before = invoke.mock.calls.length;
  await act(async () => {
    window.dispatchEvent(new KeyboardEvent('keydown', {
      bubbles: true, cancelable: true, key: 'h', code: 'KeyH', ctrlKey: true,
    }));
  });
  const reads = ['get_home_overview', 'list_empty_sessions', 'closed_chat_owners'];
  expect(invoke.mock.calls.slice(before).map(([cmd]) => cmd).filter(cmd => reads.includes(cmd))).toEqual(reads);
  expect(container.querySelector('.palette-panel')).not.toBeNull();
  return container.querySelectorAll('.palette-closed-row');
}

it.each(['matching', 'replaced', 'failed', 'absent'] as const)(
  'shares one request and checks the closed copy independently (%s)', async kind => {
    const canReopen = await saveClosedCopy();
    await restoreTabs({ owners: () => {
      if (kind === 'failed') throw Error('Temporary outage');
      if (kind === 'absent') return [];
      return [kind === 'matching' ? owner : { ...owner, created_at: owner.created_at + 1 }];
    } });
    expect(lookups()).toEqual([['closed_chat_owners', { sessionIds: [foreign.id] }]]);
    expect(savedViews()).toEqual(kind === 'absent' ? ['here', 'third'] : ['here', 'older', 'third', 'copy']);
    expect(await canReopen()).toBe(kind === 'matching');
    expect(lookups()).toHaveLength(1);
    expect(await historyRows()).toHaveLength(kind === 'matching' ? 1 : 0);
    expect(loads()).toEqual([]);
  });

it('keeps the closed history usable when a separate open batch fails', async () => {
  const canReopen = await saveClosedCopy();
  await restoreTabs({ missingTab: true, owners: ids => {
    if (ids.includes(missing.id)) throw Error('Separate read failed');
    return [owner];
  } });
  expect(lookups().map(([, args]) => args.sessionIds)).toEqual([[foreign.id], [missing.id]]);
  expect(savedViews()).toEqual(['here', 'older', 'third', 'copy', 'gone']);
  expect(await canReopen()).toBe(true);
  expect(await historyRows()).toHaveLength(1);
  expect(loads()).toEqual([]);
});

it('uses a new lookup on refresh and drops an older shared absence after the new owner arrived', async () => {
  const canReopen = await saveClosedCopy();
  const replies: ((rows: unknown[]) => void)[] = [];
  await restoreTabs({
    refusal: 'another workspace operation is in progress',
    owners: () => replies.length === 2 ? [owner] : new Promise(resolve => replies.push(resolve)),
  });
  expect(replies).toHaveLength(1);
  await selectSlot('2');
  expect(lookups().map(([, args]) => args.sessionIds)).toEqual([[foreign.id], [foreign.id]]);
  await act(async () => replies[1]([owner]));
  await act(async () => replies[0]([]));
  expect(loadPreferences().activeTabId).toBe('here');
  expect(savedViews()).toEqual(['here', 'older', 'third', 'copy']);
  expect(document.activeElement).toBe(container.querySelector('.composer-input'));
  expect(await canReopen()).toBe(true);
  expect(lookups()).toHaveLength(2);
  expect(await historyRows()).toHaveLength(1);
  expect(loads()).toEqual([['open_session_anywhere', { sessionId: foreign.id }]]);
});
