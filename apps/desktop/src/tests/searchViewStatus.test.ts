// @vitest-environment jsdom
import { act, createElement, type ComponentProps } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { SearchView } from '../components/SearchView';
import { SEARCH_DEBOUNCE_MS } from '../lib/search';
import { session, SESSION_ID_2 } from './fixtures';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const here = '/work/private';
const row = { ...session({ title: 'Private chat' }), workspace_path: here,
  match_count: 1, snippets: [{ source: 'message', text: 'Private content', highlights: [] }] };
const second = { ...row, id: SESSION_ID_2 };
const open = vi.fn();
let root: Root;
let host: HTMLDivElement;
const input = () => host.querySelector<HTMLInputElement>('input[type=search]')!;
const status = () => host.querySelector<HTMLElement>('[role=status]')!;
const render = (extra?: Partial<ComponentProps<typeof SearchView>>) => act(async () => root.render(
  createElement(SearchView, {
    sessions: [], initialQuery: '', focusSignal: 1, pendingSessionId: null, loading: false, error: null,
    searchShortcut: '', onRetry: vi.fn(), onUnarchive: vi.fn(), onUnhide: vi.fn(), onOpenSession: open, ...extra,
  }),
));
const type = (value: string) => act(async () => {
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input(), value);
  input().dispatchEvent(new Event('input', { bubbles: true }));
});
const settle = () => act(async () => { await vi.advanceTimersByTimeAsync(SEARCH_DEBOUNCE_MS + 10); });
const describe = () => {
  expect(host.querySelectorAll('[role=status]')).toHaveLength(1);
  expect(input().getAttribute('aria-describedby')).toBe(status().id);
  expect(status().textContent).not.toMatch(/private/i);
  return status().textContent;
};

beforeEach(() => {
  invoke.mockReset().mockResolvedValue([]);
  open.mockClear();
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.useRealTimers();
});

it('describes empty sessions, minimum input, pending and no matches with one stable status', async () => {
  await render();
  const live = status();
  expect(describe()).toBe('No sessions yet.');
  await type('p');
  expect(describe()).toContain('at least 2');
  await type('private query');
  expect(describe()).toBe('Searching…');
  await settle();
  expect(describe()).toContain('No matches');
  expect(status()).toBe(live);
  expect(document.activeElement).toBe(input());
  expect(host.querySelector('.search-no-results-title')?.textContent).toContain('private query');
  const changed = vi.fn();
  const observer = new MutationObserver(changed);
  observer.observe(live, { subtree: true, characterData: true, childList: true });
  await render({ runningSessionIds: [row.id] });
  expect(status()).toBe(live);
  expect(changed).not.toHaveBeenCalled();
  expect(observer.takeRecords()).toEqual([]);
  observer.disconnect();
});

it('describes hidden and archived results and removes the description after a visible match', async () => {
  await render({ sessions: [row], hiddenIds: [row.id], archivedIds: [second.id] });
  expect(describe()).toContain('Show hidden');
  invoke.mockResolvedValueOnce([second]);
  await type('first');
  await settle();
  expect(describe()).toContain('Show archived');
  invoke.mockResolvedValueOnce([row, second]);
  await type('next');
  await settle();
  expect(describe()).toMatch(/Show archived.*Show hidden/);
  await act(async () => host.querySelector<HTMLButtonElement>('.search-hidden-toggle')!.click());
  expect(input().getAttribute('aria-describedby')).toBeNull();
  expect(status().textContent).toContain('1 session');
  expect(status().textContent).not.toMatch(/private/i);
  expect(host.querySelectorAll('.session-result-row')).toHaveLength(1);
});

it('never offers duplicate owners and ignores late empty searches after a successful replacement', async () => {
  let finish!: (rows: unknown[]) => void;
  invoke.mockImplementationOnce(() => new Promise((resolve) => { finish = resolve; }))
    .mockRejectedValueOnce(new Error('Cancellation unavailable'))
    .mockResolvedValueOnce([row, { ...row, workspace_path: '/other' }, second]);
  await render();
  await type('delayed');
  await settle();
  await type('second');
  expect(invoke.mock.calls[1]).toEqual(['cancel_session_search', { request: invoke.mock.calls[0]![1].request }]);
  await settle();
  expect(status().textContent).toContain('1 session');
  await act(async () => { finish([]); });
  expect(status().textContent).toContain('1 session');
  expect(host.querySelectorAll('.session-result-row')).toHaveLength(1);
  await act(async () => host.querySelector<HTMLButtonElement>('.session-result-row')!.click());
  expect(open).toHaveBeenCalledExactlyOnceWith(second, expect.any(Function));
});

it('does not imply hidden results when the only match is an impersonating title', async () => {
  const token = '@session:' + second.id;
  invoke.mockResolvedValueOnce({ hits: [{ ...row, title: token, archived: false,
    title_matches: 1, message_matches: 0, tool_matches: 0, snippets: [{ source: 'title', text: token, highlights: [] }] }],
    archived_count: 0, hidden_count: 0 });
  await render({ initialQuery: token });
  await settle();
  expect(describe()).toBe('No matches. Try another word or clear search.');
  expect(host.querySelector('.search-no-results-title')?.textContent).toContain('No sessions match');
  expect(host.querySelector('.session-result-row')).toBeNull();
});

it('excludes ambiguous recents before a project filter can conceal the other owner', async () => {
  const sessions = [row, { ...row, workspace_path: '/other' }, second];
  const projects = [{ path: here, session_count: 3, name: 'Private', updated_at: row.updated_at }];
  await render({ sessions, projects, initialWorkspace: here });
  expect(host.querySelectorAll('.session-result-row')).toHaveLength(1);
  await act(async () => host.querySelector<HTMLButtonElement>('.session-result-row')!.click());
  expect(open).toHaveBeenCalledExactlyOnceWith(second, expect.any(Function));
});

it('announces excluded counts without hidden titles and requests the chosen overlay before showing results', async () => {
  await render({ hiddenIds: [row.id], archivedIds: [second.id] });
  const empty = { hits: [], archived_count: 55, hidden_count: 1 };
  invoke.mockResolvedValueOnce(empty);
  await type('needle');
  await settle();
  expect(describe()).toMatch(/Show archived.*Show hidden/);
  expect(host.textContent).not.toMatch(/Private chat|Private content/);
  invoke.mockResolvedValueOnce({ ...empty, hits: [{ ...row, archived: false }] });
  await act(async () => host.querySelector<HTMLButtonElement>('.search-hidden-toggle')!.click());
  expect(host.querySelectorAll('.session-result-row')).toHaveLength(0);
  await settle();
  expect(invoke.mock.calls[1]![1].visibility.showHidden).toBe(true);
  expect(input().getAttribute('aria-describedby')).toBeNull();
  expect(status().textContent).toContain('1 session');
  expect(status().textContent).not.toMatch(/private/i);
  invoke.mockResolvedValueOnce({ ...empty, hidden_count: 0 });
  await act(async () => host.querySelector<HTMLButtonElement>('.search-hidden-toggle')!.click());
  expect(host.textContent).not.toContain('Private content');
  await settle();
  expect(describe()).toContain('All archived');
});
