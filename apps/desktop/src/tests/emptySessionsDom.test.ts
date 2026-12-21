// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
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
