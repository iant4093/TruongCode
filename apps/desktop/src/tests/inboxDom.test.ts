// @vitest-environment jsdom
// T66 DOM tests: the Inbox sidebar layout — group order/counts, project lines,
// draft cards + new-thread draft, Needs attention (unread + approval/question),
// Working, Pinned, Recent Show more, Archived toggle + active peek, row menu
// callbacks, empty/loading/error/truncation states, and no tab strip / project
// groups while Inbox is active.
import { act, createElement, type ComponentProps } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { HomeOverview, HomeSession, ProjectDto, SessionDto } from '../contract';
import { Sidebar } from '../components/Sidebar';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const NOW = 1_800_000_000_000;
const MIN = 60_000;
const AURORA = '/work/aurora';
const BOREALIS = '/work/borealis';

type SidebarProps = ComponentProps<typeof Sidebar>;

const PROJECTS: ProjectDto[] = [
  { path: AURORA, name: 'aurora', session_count: 12, updated_at: NOW },
  { path: BOREALIS, name: 'borealis', session_count: 4, updated_at: NOW - 5 * MIN },
];

function session(overrides: Partial<SessionDto> = {}): SessionDto {
  return {
    id: 'a-1',
    parent_id: null,
    title: 'Aurora thread',
    mode: 'build',
    model_id: 'muse-ember-1.1',
    created_at: NOW - 60 * MIN,
    updated_at: NOW - MIN,
    ...overrides,
  };
}

function home(path: string, overrides: Partial<HomeSession> = {}): HomeSession {
  return { ...session(overrides), workspace_path: path };
}

const BOARD: SessionDto[] = [
  session({ id: 'needs-unread', title: 'Unread thread', updated_at: NOW - 1 * MIN }),
  session({ id: 'needs-approval', title: 'Approval thread', updated_at: NOW - 2 * MIN }),
  session({ id: 'needs-question', title: 'Question thread', updated_at: NOW - 3 * MIN }),
  session({ id: 'working', title: 'Working thread', updated_at: NOW - 4 * MIN }),
  session({ id: 'pinned', title: 'Pinned thread', updated_at: NOW - 5 * MIN }),
  session({ id: 'recent-1', title: 'Recent one', updated_at: NOW - 6 * MIN }),
  session({ id: 'draft-session', title: 'Drafted thread', updated_at: NOW - 7 * MIN }),
  session({ id: 'archived-1', title: 'Archived thread', updated_at: NOW - 8 * MIN }),
  session({ id: 'child', parent_id: 'recent-1', title: 'Child thread', updated_at: NOW - 9 * MIN }),
];

const OVERVIEW: HomeOverview = {
  workspace_path: AURORA,
  projects: PROJECTS,
  sessions: [
    home(AURORA, { id: 'needs-unread', title: 'Unread thread', updated_at: NOW - 1 * MIN }),
    home(BOREALIS, { id: 'b-unread', title: 'Borealis unread', updated_at: NOW - 10 * MIN }),
    home(BOREALIS, { id: 'b-recent', title: 'Borealis recent', updated_at: NOW - 20 * MIN }),
  ],
};

let container: HTMLDivElement;
let root: Root;
let rafSpy: ReturnType<typeof vi.spyOn>;

beforeEach(() => {
  vi.useFakeTimers({ toFake: ['Date'] });
  vi.setSystemTime(NOW);
  // T71 collapse state persists in localStorage; each test starts clean
  // (Inbox default: Archived collapsed, every other group expanded).
  window.localStorage.clear();
  document.documentElement.style.removeProperty('--sidebar-width');
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
  rafSpy = vi.spyOn(window, 'requestAnimationFrame').mockImplementation((callback) => {
    callback(0);
    return 1;
  });
  void rafSpy;
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  vi.useRealTimers();
  vi.restoreAllMocks();
});

function baseProps(overrides: Partial<SidebarProps> = {}): SidebarProps {
  return {
    layout: 'inbox',
    view: 'workbench',
    phase: 'ready',
    sessions: BOARD.filter((s) => s.id !== 'archived-1'),
    allSessions: BOARD,
    overview: OVERVIEW,
    overviewLoading: false,
    overviewError: null,
    projects: PROJECTS,
    drafts: { 'session:draft-session': 'Finish the release notes\nwith a second line' },
    waitingSignals: [
      { sessionId: 'needs-approval', kind: 'approval' },
      { sessionId: 'needs-question', kind: 'question' },
    ],
    pinnedIds: ['pinned'],
    archivedIds: ['archived-1'],
    unreadIds: ['needs-unread', 'b-unread', 'draft-session'],
    mutedIds: [],
    hiddenIds: [],
    pendingDeletedIds: [],
    activeSessionId: 'needs-unread',
    runningSessionId: 'working',
    workspacePath: AURORA,
    pendingSessionId: null,
    resyncing: false,
    locked: false,
    projectMenuOpen: false,
    projectDisabled: false,
    onOpenHome: vi.fn(),
    onOpenSearch: vi.fn(),
    onNewSession: vi.fn(),
    onOpenNewThreadDraft: vi.fn(),
    onSelectSession: vi.fn(),
    onOpenProjectMenu: vi.fn(),
    onOpenSettings: vi.fn(),
    sessionMenuId: null,
    onOpenSessionMenu: vi.fn(),
    onRetryOverview: vi.fn(),
    ...overrides,
  };
}

function render(overrides: Partial<SidebarProps> = {}) {
  const props = baseProps(overrides);
  act(() => {
    root.render(createElement(Sidebar, props));
  });
  return props;
}

const section = (id: string) =>
  container.querySelector<HTMLElement>(`[data-inbox-section="${id}"]`);
const sectionIds = () =>
  Array.from(container.querySelectorAll<HTMLElement>('.inbox-group')).map(
    (el) => el.getAttribute('data-inbox-section') ?? '',
  );
const rowIds = (id: string) =>
  Array.from(
    container.querySelectorAll<HTMLElement>(`[data-inbox-section="${id}"] .inbox-row`),
  ).map((el) => el.getAttribute('data-session-id') ?? '');
const groupCount = (id: string) =>
  section(id)?.querySelector('.inbox-group-count')?.textContent ?? '';
const inboxRow = (id: string) =>
  container.querySelector<HTMLButtonElement>(`[data-testid="inbox-row-${id}"]`);

describe('Sidebar — Inbox layout (T66)', () => {
  const manyDrafts = Array.from({ length: 11 }, (_, i) =>
    session({ id: `d${i}`, updated_at: NOW - i * MIN }));
  const draftIds = manyDrafts.map((chat) => chat.id);
  const overflow = {
    sessions: manyDrafts, allSessions: manyDrafts, overview: null, activeSessionId: 'd0',
    drafts: Object.fromEntries(draftIds.map((id) => [`session:${id}`, `Saved ${id}`])),
    unreadIds: ['d9', 'd10'],
  };
  const draftButton = (id: string) =>
    container.querySelector<HTMLButtonElement>(`[data-testid="inbox-draft-row-${id}"]`);
  const showDrafts = () => container.querySelector<HTMLButtonElement>('[data-testid="inbox-show-drafts"]');

  it('shows all saved drafts, focuses the first revealed button and keeps the selection in the short list', () => {
    const props = render(overflow);
    expect(rowIds('drafts')).toEqual(draftIds.slice(0, 8));
    expect(groupCount('drafts')).toBe('11');
    const more = showDrafts()!;
    expect(more.getAttribute('aria-controls')).toBe('inbox-group-drafts-rows');
    expect(more.getAttribute('aria-label')).toBe('Show all 11 drafts');
    expect(more.getAttribute('aria-expanded')).toBe('false');
    act(() => more.click());
    expect(rowIds('drafts')).toEqual(draftIds);
    expect(document.activeElement).toBe(draftButton('d8'));
    expect(more.getAttribute('aria-label')).toBe('Show fewer drafts');
    expect(more.getAttribute('aria-expanded')).toBe('true');
    expect(draftButton('d10')?.getAttribute('aria-description')).toBe('Unread. Open the draft');
    act(() => draftButton('d10')!.click());
    expect(props.onSelectSession).toHaveBeenCalledExactlyOnceWith('d10');
    render({ ...props, activeSessionId: 'd10', unreadIds: ['d9'] });
    act(() => more.click());
    expect(rowIds('drafts')).toEqual([...draftIds.slice(0, 7), 'd10']);
    expect(draftButton('d10')?.getAttribute('aria-current')).toBe('true');
    expect(draftButton('d10')?.dataset.unread).toBeUndefined();
    act(() => more.click());
    expect(document.activeElement).toBe(draftButton('d7'));
    expect(rowIds('drafts')).toEqual(draftIds);
  });

  it('reveals an older unread selection after navigation and rechecks drafts on changes and project switches', () => {
    const props = render(overflow);
    const toggle = container.querySelector<HTMLButtonElement>('[data-inbox-group-toggle="drafts"]')!;
    act(() => toggle.click());
    expect(showDrafts()).toBeNull();
    render({ ...props, activeSessionId: 'd9' });
    expect(toggle.getAttribute('aria-expanded')).toBe('true');
    expect(rowIds('drafts')).toEqual([...draftIds.slice(0, 7), 'd9']);
    expect(draftButton('d9')?.getAttribute('aria-current')).toBe('true');
    act(() => showDrafts()!.click());
    render({ ...props, drafts: { ...props.drafts, 'session:d9': 'Revised', 'session:d10': '' } });
    expect(rowIds('drafts')).toEqual(draftIds.slice(0, 10));
    expect(draftButton('d9')?.title).toContain('Revised');
    expect(inboxRow('d10')?.dataset.unread).toBe('true');
    render({ ...props, pendingDeletedIds: ['d8', 'd9', 'd10'] });
    expect(showDrafts()).toBeNull();
    render(props);
    expect(rowIds('drafts')).toEqual(draftIds.slice(0, 8));
    act(() => showDrafts()!.click());
    render({ ...props, workspacePath: BOREALIS });
    expect(rowIds('drafts')).toEqual(draftIds.slice(0, 8));
    render(props);
    expect(showDrafts()?.getAttribute('aria-expanded')).toBe('false');
  });

  it('only dismisses owned Inbox rows and the displayed new-thread draft, never an archive or a menu', () => {
    const onDismissRow = vi.fn();
    const parked = { text: 'parked', projectName: 'Aurora', imageCount: 0, quoteCount: 0, flags: [], active: false };
    const props = render({ onDismissRow, activeSessionId: 'archived-1', drafts: {
      new: 'parked', 'session:draft-session': 'saved',
    }, newThreadDraft: parked });
    const middle = (element: Element) => {
      for (const type of ['mousedown', 'auxclick']) {
        const event = new MouseEvent(type, { button: 1, bubbles: true, cancelable: true });
        act(() => { element.dispatchEvent(event); });
        expect(event.defaultPrevented).toBe(true);
      }
    };
    const draft = () => container.querySelector('[data-testid=inbox-draft-row-new]')!;
    middle(inboxRow('archived-1')!);
    middle(draft());
    expect(onDismissRow).not.toHaveBeenCalled();
    middle(container.querySelector('[data-testid=inbox-draft-row-draft-session]')!);
    middle(inboxRow('b-recent')!);
    render({ ...props, activeSessionId: null, newThreadDraft: { ...parked, active: true } });
    middle(draft());
    expect(onDismissRow.mock.calls.map(([target]) => [target.id, target.workspace])).toEqual([
      ['draft-session', AURORA], ['b-recent', BOREALIS], [null, AURORA],
    ]);
    expect(props.onOpenNewThreadDraft).not.toHaveBeenCalled();
    expect(props.onOpenSessionMenu).not.toHaveBeenCalled();
    expect(props.onSelectSession).not.toHaveBeenCalled();
  });

  it('renders the six groups in OpenCode order with counts, project lines and no tabs/project groups', () => {
    render();
    const aside = container.querySelector('.app-sidebar');
    expect(aside?.getAttribute('data-layout')).toBe('inbox');
    expect(aside?.getAttribute('data-inbox-layout')).toBe('true');
    expect(container.querySelector('[data-testid="sidebar-inbox"]')).not.toBeNull();
    // Existing rail furniture is gone: no project groups, no "Session" label, no Open tabs section.
    expect(container.querySelectorAll('[data-testid="sidebar-project-group"]')).toHaveLength(0);
    expect(container.querySelector('.session-section-label')).toBeNull();
    expect(container.querySelector('.sidebar-tabs')).toBeNull();
    // Sections in order: Drafts, Needs attention, Working, Pinned, Recent, Archived.
    expect(sectionIds()).toEqual(['drafts', 'needs', 'working', 'pinned', 'recent', 'archived']);
    expect(
      Array.from(container.querySelectorAll('.inbox-group-name')).map((el) => el.textContent),
    ).toEqual(['Drafts', 'Needs attention', 'Working', 'Pinned', 'Recent', 'Archived']);
    expect(groupCount('drafts')).toBe('1');
    expect(groupCount('needs')).toBe('4');
    expect(groupCount('working')).toBe('1');
    expect(groupCount('pinned')).toBe('1');
    expect(groupCount('recent')).toBe('2');
    expect(groupCount('archived')).toBe('1');
    // Each session appears exactly once (children excluded, archived not in Recent).
    const allRows = Array.from(container.querySelectorAll<HTMLElement>('.inbox-row'));
    const ids = allRows.map((el) => el.getAttribute('data-session-id'));
    expect(new Set(ids).size).toBe(ids.length);
    expect(ids).not.toContain('child');
    const recent = inboxRow('recent-1');
    expect(recent?.querySelector('.inbox-row-project')?.textContent).toBe('aurora');
    expect(recent?.querySelector('.inbox-row-age')?.textContent).toBe('6m ago');
    // Cross-project rows carry the right project line.
    expect(inboxRow('b-recent')?.querySelector('.inbox-row-project')?.textContent).toBe('borealis');
    expect(inboxRow('b-recent')?.getAttribute('data-project-path')).toBe(BOREALIS);
    // Header nav + New session stay present; the project switcher is the workspace switcher.
    expect(container.querySelector('.new-session-item')).not.toBeNull();
    expect(container.querySelector('[data-testid="project-scope-label"]')?.textContent).toBe(
      'aurora',
    );
    expect(container.querySelector('.sidebar-project-switcher')?.getAttribute('data-project-scope')).toBe(
      'current',
    );
  });

  it('updates group counts and preserves unread markers and destinations while toggling on the same board', () => {
    const base = render({ unreadIds: [...baseProps().unreadIds!, 'working', 'pinned'] });
    expect(groupCount('needs')).toBe('6');
    expect(section('working')).toBeNull();
    expect(section('pinned')).toBeNull();
    const filtered = render({ ...base, inboxNeedsAttentionOnly: true });
    expect(rowIds('needs')).toEqual(['needs-question', 'needs-approval']);
    expect(groupCount('needs')).toBe('2');
    expect(groupCount('drafts')).toBe('1');
    expect(groupCount('working')).toBe('1');
    expect(groupCount('pinned')).toBe('1');
    expect(groupCount('recent')).toBe('4');
    expect(groupCount('archived')).toBe('1');
    expect(rowIds('recent')).toEqual(['needs-unread', 'recent-1', 'b-unread', 'b-recent']);
    expect(inboxRow('b-unread')?.dataset.projectPath).toBe(BOREALIS);
    for (const id of ['working', 'pinned', 'needs-unread', 'b-unread']) {
      const row = inboxRow(id)!;
      expect(row.dataset.unread).toBe('true');
      expect(row.title).toContain('Unread');
      expect(row.querySelector('.inbox-row-unread-dot')).not.toBeNull();
    }
    expect(draftButton('draft-session')?.dataset.unread).toBe('true');
    act(() => inboxRow('pinned')!.click());
    expect(filtered.onSelectSession).toHaveBeenCalledExactlyOnceWith('pinned');
    render({ ...filtered, waitingSignals: [] });
    expect(section('needs')).toBeNull();
    expect(groupCount('recent')).toBe('6');
    render(base);
    expect(groupCount('needs')).toBe('6');
    expect(groupCount('recent')).toBe('2');
  });

  const recentOverflow = { ...overflow, drafts: {}, waitingSignals: [], unreadIds: [], runningSessionId: null };
  const recentToggle = () =>
    container.querySelector<HTMLButtonElement>('[data-testid="inbox-show-more"]')!;

  it.each([['d0', 'd8'], ['d10', 'd7']])(
    'reveals the first new Recent row by keyboard with active %s and keeps collapse in view',
    (activeSessionId, firstNew) => {
      const props = render({ ...recentOverflow, activeSessionId });
      const more = recentToggle();
      more.scrollIntoView = vi.fn();
      more.focus();
      expect(inboxRow(firstNew)).toBeNull();
      act(() => more.click());
      const row = inboxRow(firstNew)!;
      expect(document.activeElement).toBe(row);
      expect(inboxRow(activeSessionId)?.getAttribute('aria-current')).toBe('true');
      expect(rowIds('recent')).toEqual(draftIds);
      const repeat = new KeyboardEvent('keydown', { key: 'Enter', repeat: true, cancelable: true, bubbles: true });
      row.dispatchEvent(repeat);
      expect(repeat.defaultPrevented).toBe(true);
      more.focus();
      act(() => more.click());
      expect(more.getAttribute('aria-expanded')).toBe('false');
      expect(document.activeElement).toBe(more);
      expect(more.scrollIntoView).toHaveBeenCalledWith({ block: 'nearest' });
      expect(props.onSelectSession).not.toHaveBeenCalled();
    },
  );

  it('does not redirect a held Space press to a replacement Recent session', () => {
    const props = render(recentOverflow);
    const more = recentToggle();
    more.focus();
    more.dispatchEvent(new KeyboardEvent('keydown', { key: ' ', bubbles: true }));
    const refreshed = manyDrafts.map((row) => row.id === 'd8' ? { ...row, created_at: NOW } : row);
    render({ ...props, sessions: refreshed, allSessions: refreshed });
    act(() => more.click());
    expect(inboxRow('d8')).not.toBeNull();
    expect(document.activeElement).toBe(more);
    expect(props.onSelectSession).not.toHaveBeenCalled();
  });

  it.each([{ locked: true }, { pendingSessionId: 'd5' }])(
    'keeps focus on the toggle when the revealed Recent rows are disabled by %o',
    (guard) => {
      const props = render({ ...recentOverflow, ...guard });
      const more = recentToggle();
      more.focus();
      act(() => more.click());
      expect(inboxRow('d8')?.disabled).toBe(true);
      expect(document.activeElement).toBe(more);
      expect(props.onSelectSession).not.toHaveBeenCalled();
    },
  );

  it('retains ordinary pointer behavior when expanding Recent', () => {
    const props = render(recentOverflow);
    const more = recentToggle();
    more.focus();
    more.scrollIntoView = vi.fn();
    act(() => { more.dispatchEvent(new MouseEvent('click', { bubbles: true, detail: 1 })); });
    expect(rowIds('recent')).toEqual(draftIds);
    expect(document.activeElement).toBe(more);
    expect(more.scrollIntoView).not.toHaveBeenCalled();
    expect(props.onSelectSession).not.toHaveBeenCalled();
  });

  it('keeps an active older Recent row visible and avoids a stale selection after a project change', () => {
    const base = render({
      ...overflow, drafts: {}, waitingSignals: [], inboxNeedsAttentionOnly: true,
      unreadIds: ['d10'], activeSessionId: 'd0', runningSessionId: null,
    });
    expect(section('needs')).toBeNull();
    expect(groupCount('recent')).toBe('11');
    expect(rowIds('recent')).toEqual(draftIds.slice(0, 8));
    expect(container.querySelector('[data-testid="inbox-caught-up"]')).toBeNull();
    render({ ...base, activeSessionId: 'd10', unreadIds: [] });
    expect(rowIds('recent')).toEqual([...draftIds.slice(0, 7), 'd10']);
    expect(inboxRow('d10')?.getAttribute('aria-current')).toBe('true');
    expect(container.querySelector('[data-testid="inbox-caught-up"]')).not.toBeNull();
    const more = container.querySelector<HTMLButtonElement>('[data-testid="inbox-show-more"]')!;
    act(() => more.click());
    expect(rowIds('recent')).toEqual(draftIds);
    act(() => more.click());
    expect(rowIds('recent')).toHaveLength(8);
    const foreign = manyDrafts.map(row => ({ ...row, workspace_path: AURORA }));
    render({ ...base, activeSessionId: 'd10', workspacePath: BOREALIS, sessions: [], allSessions: [],
      overview: { workspace_path: BOREALIS, sessions: foreign, projects: PROJECTS } });
    expect(rowIds('recent')).toEqual(draftIds.slice(0, 8));
    expect(inboxRow('d10')).toBeNull();
  });

  it('renders Needs attention flags: unread dot, approval/question labels, active row; children hidden', () => {
    render({ activeSessionId: 'needs-unread' });
    // Waiting threads lead, longest-waiting first (question then approval here),
    // followed by unread threads newest first.
    expect(rowIds('needs')).toEqual([
      'needs-question',
      'needs-approval',
      'needs-unread',
      'b-unread',
    ]);
    const unread = inboxRow('needs-unread')!;
    expect(unread.getAttribute('aria-current')).toBe('true');
    expect(unread.classList.contains('is-active')).toBe(true);
    expect(unread.getAttribute('data-unread')).toBe('true');
    expect(unread.querySelector('[data-testid="inbox-unread-dot-needs-unread"]')).not.toBeNull();
    const approval = inboxRow('needs-approval')!;
    expect(approval.getAttribute('data-waiting')).toBe('approval');
    expect(approval.querySelector('[data-testid="inbox-waiting-needs-approval"]')?.textContent).toBe(
      'Approval',
    );
    const question = inboxRow('needs-question')!;
    expect(question.getAttribute('data-waiting')).toBe('question');
    expect(question.querySelector('[data-testid="inbox-waiting-needs-question"]')?.textContent).toBe(
      'Question',
    );
    // The unread cross-project row is here too, even though scope is current.
    expect(inboxRow('b-unread')?.getAttribute('data-unread')).toBe('true');
    // No row lost its unread dot when muted would hide it: muted cases are separate.
    expect(container.querySelector('[data-testid="inbox-row-child"]')).toBeNull();
  });

  it('mutes the unread signal (row stays in Recent) while a waiting muted thread remains in Needs attention', () => {
    render({
      unreadIds: ['recent-1'],
      mutedIds: ['recent-1', 'needs-question'],
      waitingSignals: [{ sessionId: 'needs-question', kind: 'question' }],
    });
    expect(rowIds('needs')).toEqual(['needs-question']);
    const recent = inboxRow('recent-1')!;
    expect(recent.getAttribute('data-unread')).toBeNull();
    expect(recent.getAttribute('data-muted')).toBe('true');
    expect(recent.querySelector('[data-testid="inbox-muted-icon-recent-1"]')).not.toBeNull();
    expect(recent.querySelector('[data-testid="inbox-unread-dot-recent-1"]')).toBeNull();
  });

  it('shows the running thread in Working with a spinner when nothing needs attention', () => {
    render({
      runningSessionId: 'recent-1',
      unreadIds: [],
      waitingSignals: [],
    });
    expect(rowIds('working')).toEqual(['recent-1']);
    const row = inboxRow('recent-1')!;
    expect(row.getAttribute('data-running')).toBe('true');
    expect(row.querySelector('[data-testid="inbox-running-recent-1"]')).not.toBeNull();
    expect(row.querySelector('.inbox-row-running .spin')).not.toBeNull();
    // Working takes priority over Pinned/Recent; the session is not repeated there.
    expect(rowIds('recent')).not.toContain('recent-1');
    expect(rowIds('pinned')).toEqual(['pinned']);
  });

  it('leads Working with the running thread and hides it from Pinned when it is pinned', () => {
    render({ runningSessionId: 'pinned', pinnedIds: ['pinned'] });
    expect(rowIds('working')).toEqual(['pinned']);
    expect(rowIds('pinned')).toEqual([]);
  });

  it('renders Drafts with snippet, project and draft markers; clicking opens the session or new-thread draft', () => {
    const props = render({
      drafts: {
        'session:draft-session': 'Finish the release notes\nwith a second line',
        new: 'Start from the inbox\nnext line',
      },
      activeSessionId: null,
    });
    const drafts = section('drafts')!;
    const buttons = Array.from(drafts.querySelectorAll<HTMLButtonElement>('.inbox-row'));
    expect(buttons).toHaveLength(2);
    // New-thread draft leads with the active project's name.
    const newDraft = container.querySelector<HTMLButtonElement>(
      '[data-testid="inbox-draft-row-new"]',
    )!;
    expect(newDraft.getAttribute('data-draft-key')).toBe('new');
    expect(newDraft.querySelector('.inbox-row-title')?.textContent).toBe('Start from the inbox');
    expect(newDraft.querySelector('.inbox-row-project')?.textContent).toBe('aurora');
    expect(newDraft.querySelector('.inbox-row-draft-tag')?.textContent).toBe('Draft');
    act(() => newDraft.click());
    expect(props.onOpenNewThreadDraft).toHaveBeenCalledTimes(1);
    expect(props.onSelectSession).not.toHaveBeenCalled();
    // Session draft: snippet, project, Draft tag, age, unread dot; no menu for the bare new draft.
    const sessionDraft = container.querySelector<HTMLButtonElement>(
      '[data-testid="inbox-draft-row-draft-session"]',
    )!;
    expect(sessionDraft.querySelector('.inbox-row-title')?.textContent).toBe(
      'Finish the release notes',
    );
    expect(sessionDraft.querySelector('.inbox-row-project')?.textContent).toBe('aurora');
    expect(sessionDraft.querySelector('.inbox-row-age')?.textContent).toBe('7m ago');
    expect(sessionDraft.getAttribute('data-unread')).toBe('true');
    expect(
      sessionDraft.querySelector('[data-testid="inbox-draft-unread-dot-draft-session"]'),
    ).not.toBeNull();
    expect(newDraft.closest('.inbox-row-wrap')?.querySelector('.inbox-row-actions')).toBeNull();
    const actions = sessionDraft
      .closest('.inbox-row-wrap')!
      .querySelector<HTMLButtonElement>('.inbox-row-actions')!;
    act(() => actions.click());
    expect(props.onOpenSessionMenu).toHaveBeenCalledWith('draft-session', actions);
    act(() => sessionDraft.click());
    expect(props.onSelectSession).toHaveBeenCalledWith('draft-session');
    // Drafted session is not repeated in Needs/Recent.
    expect(rowIds('needs')).not.toContain('draft-session');
    expect(rowIds('recent')).not.toContain('draft-session');
  });

  it('collapses Recent at 8 rows with Show more / Show less', () => {
    const many = Array.from({ length: 11 }, (_, index) =>
      session({
        id: `r-${String(index).padStart(2, '0')}`,
        title: `Recent ${index}`,
        updated_at: NOW - (index + 1) * MIN,
      }),
    );
    render({
      sessions: many,
      allSessions: many,
      overview: { workspace_path: AURORA, projects: PROJECTS, sessions: [] },
      drafts: {},
      waitingSignals: [],
      unreadIds: [],
      pinnedIds: [],
      archivedIds: [],
      runningSessionId: null,
      activeSessionId: 'r-00',
    });
    expect(groupCount('recent')).toBe('11');
    expect(rowIds('recent')).toHaveLength(8);
    const more = container.querySelector<HTMLButtonElement>('[data-testid="inbox-show-more"]')!;
    expect(more.textContent).toContain('Show more');
    expect(more.textContent).toContain('3');
    expect(more.getAttribute('aria-expanded')).toBe('false');
    act(() => more.click());
    expect(rowIds('recent')).toHaveLength(11);
    expect(more.getAttribute('aria-expanded')).toBe('true');
    expect(more.textContent).toContain('Show less');
    act(() => more.click());
    expect(rowIds('recent')).toHaveLength(8);
  });

  it('starts Archived collapsed, expands on toggle, and peeks the open archived thread when collapsed', () => {
    render();
    expect(section('archived')?.querySelector('.inbox-group-toggle')?.textContent).toContain(
      'Archived',
    );
    expect(container.querySelector('[data-testid="inbox-archived-toggle"]')?.getAttribute('aria-expanded')).toBe(
      'false',
    );
    expect(rowIds('archived')).toEqual([]);
    const toggle = container.querySelector<HTMLButtonElement>('[data-testid="inbox-archived-toggle"]')!;
    act(() => toggle.click());
    expect(toggle.getAttribute('aria-expanded')).toBe('true');
    expect(rowIds('archived')).toEqual(['archived-1']);
    act(() => toggle.click());
    expect(rowIds('archived')).toEqual([]);

    // T71: navigating to an archived thread auto-expands its collapsed group
    // (explicit navigation reveals the active row).
    act(() => root.unmount());
    root = createRoot(container);
    const peekProps = render({ activeSessionId: 'archived-1' });
    expect(rowIds('archived')).toEqual(['archived-1']);
    expect(
      container.querySelector('[data-testid="inbox-archived-toggle"]')?.getAttribute('aria-expanded'),
    ).toBe('true');
    // Collapsing the active group again is allowed and keeps the open archived
    // thread visible as a peek with the explanatory note.
    act(() =>
      container
        .querySelector<HTMLButtonElement>('[data-testid="inbox-archived-toggle"]')!
        .click(),
    );
    expect(rowIds('archived')).toEqual(['archived-1']);
    expect(
      container.querySelector('[data-testid="inbox-archived-toggle"]')?.getAttribute('aria-expanded'),
    ).toBe('false');
    const peekRow = inboxRow('archived-1')!;
    expect(peekRow.getAttribute('aria-current')).toBe('true');
    expect(peekRow.getAttribute('data-archived')).toBe('true');
    expect(section('archived')?.textContent).toContain('Showing the open archived session');
    act(() => peekRow.click());
    expect(peekProps.onSelectSession).toHaveBeenCalledWith('archived-1');
  });

  it.each([false, true])('binds the archived press to its mounted owner, including a draft (%s)', drafted => {
    const onOpenInboxArchive = vi.fn<NonNullable<SidebarProps['onOpenInboxArchive']>>();
    const onSelectSession = vi.fn();
    const id = 'archived-1';
    const opts = {
      onOpenInboxArchive, onSelectSession, activeSessionId: id,
      drafts: drafted ? { ['session:' + id]: 'Saved text' } : {},
    };
    render(opts);
    const original = (drafted ? draftButton(id) : inboxRow(id))!;
    const repeat = new KeyboardEvent('keydown', { key: 'Enter', repeat: true, bubbles: true, cancelable: true });
    act(() => { original.dispatchEvent(repeat); original.click(); });
    expect(repeat.defaultPrevented).toBe(true);
    const first = onOpenInboxArchive.mock.calls[0]![0];
    expect(first).toMatchObject({ sessionId: id, workspace: AURORA, createdAt: NOW - 60 * MIN });
    expect(first.current()).toBe(true);
    act(() => { original.dispatchEvent(new MouseEvent('mousedown', { bubbles: true })); });
    const changed = BOARD.map(s => s.id === id ? { ...s, created_at: NOW } : s);
    render({ ...opts, allSessions: changed });
    expect(first.current()).toBe(false);
    expect(original.isConnected).toBe(false);
    act(() => { original.dispatchEvent(new MouseEvent('mouseup', { bubbles: true })); original.click(); });
    expect(onOpenInboxArchive).toHaveBeenCalledOnce();
    const next = (drafted ? draftButton(id) : inboxRow(id))!;
    act(() => next.click());
    const second = onOpenInboxArchive.mock.calls[1]![0];
    expect(second).toMatchObject({ sessionId: id, workspace: AURORA, createdAt: NOW });
    expect(second.current()).toBe(true);
    render({ ...opts, allSessions: changed, archivedIds: [] });
    expect(second.current()).toBe(false);
    expect(onSelectSession).not.toHaveBeenCalled();
  });

  it('wires the row ⋯ button, keyboard menu key and right-click to onOpenSessionMenu', () => {
    const props = render();
    const row = inboxRow('b-recent')!;
    const wrap = row.closest('.inbox-row-wrap') as HTMLElement;
    const actions = wrap.querySelector<HTMLButtonElement>('.inbox-row-actions')!;
    act(() => actions.click());
    expect(props.onOpenSessionMenu).toHaveBeenCalledWith('b-recent', actions);
    act(() => {
      row.dispatchEvent(
        new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: 42, clientY: 84 }),
      );
    });
    expect(props.onOpenSessionMenu).toHaveBeenLastCalledWith('b-recent', row, {
      x: 42,
      y: 84,
    });
    act(() => {
      row.dispatchEvent(
        new KeyboardEvent('keydown', { key: 'ContextMenu', bubbles: true, cancelable: true }),
      );
    });
    expect(props.onOpenSessionMenu).toHaveBeenCalledTimes(3);
    // Cross-project row click goes through the same onSelectSession policy.
    act(() => row.click());
    expect(props.onSelectSession).toHaveBeenCalledWith('b-recent');
    // The active row menu state is reflected.
    act(() => root.unmount());
    root = createRoot(container);
    render({ sessionMenuId: 'b-recent' });
    expect(
      inboxRow('b-recent')?.closest('.inbox-row-wrap')?.classList.contains('is-menu-open'),
    ).toBe(true);
  });

  it('shows the empty all-caught-up state and a quiet caught-up hint when only Recent exists', () => {
    render({
      sessions: [],
      allSessions: [],
      overview: { workspace_path: AURORA, projects: PROJECTS, sessions: [] },
      drafts: {},
      waitingSignals: [],
      unreadIds: [],
      pinnedIds: [],
      archivedIds: [],
      runningSessionId: null,
      activeSessionId: null,
    });
    const empty = container.querySelector('[data-testid="inbox-empty"]')!;
    expect(empty.textContent).toContain('You’re all caught up.');
    expect(empty.textContent).toContain('Sessions you work on will appear here.');
    expect(container.querySelector('[data-testid="inbox-caught-up"]')).toBeNull();

    act(() => root.unmount());
    root = createRoot(container);
    render({
      sessions: [session({ id: 'only', title: 'Only thread' })],
      allSessions: [session({ id: 'only', title: 'Only thread' })],
      overview: { workspace_path: AURORA, projects: PROJECTS, sessions: [] },
      drafts: {},
      waitingSignals: [],
      unreadIds: [],
      pinnedIds: [],
      archivedIds: [],
      runningSessionId: null,
      activeSessionId: null,
    });
    expect(container.querySelector('[data-testid="inbox-caught-up"]')?.textContent).toBe(
      'You’re all caught up.',
    );
    expect(container.querySelector('[data-testid="inbox-empty"]')).toBeNull();
    expect(rowIds('recent')).toEqual(['only']);
  });

  it('shows loading, error + retry and the 200-cap note around the Inbox rows', () => {
    render({ overview: null, overviewLoading: true });
    expect(container.querySelector('.sidebar-overview-status')?.textContent).toContain(
      'Loading projects…',
    );
    expect(container.querySelector('.sidebar-overview-error')).toBeNull();

    act(() => root.unmount());
    root = createRoot(container);
    const errorProps = render({ overviewError: 'overview exploded' });
    const alert = container.querySelector('.sidebar-overview-error');
    expect(alert?.textContent).toContain('Couldn’t load other projects.');
    const retry = alert?.querySelector<HTMLButtonElement>('.sidebar-overview-retry')!;
    act(() => retry.click());
    expect(errorProps.onRetryOverview).toHaveBeenCalledTimes(1);

    act(() => root.unmount());
    root = createRoot(container);
    const capped = Array.from({ length: 200 }, (_, index) =>
      home(BOREALIS, {
        id: `cap-${String(index).padStart(3, '0')}`,
        title: `Cap ${index}`,
        updated_at: NOW - index * MIN,
      }),
    );
    render({
      sessions: [],
      allSessions: [],
      overview: { workspace_path: AURORA, projects: PROJECTS, sessions: capped },
      drafts: {},
      waitingSignals: [],
      unreadIds: [],
      pinnedIds: [],
      archivedIds: [],
      runningSessionId: null,
      activeSessionId: null,
    });
    expect(container.querySelector('.sidebar-overview-note')?.textContent).toContain(
      'Showing the 200 most recent sessions across projects.',
    );
    // The Inbox is not capped at 8 in the model: Recent header shows all 200 and
    // Show more reveals the rest.
    expect(groupCount('recent')).toBe('200');
    expect(rowIds('recent')).toHaveLength(8);
  });

  it('keeps Side tabs grouped rail and Top tabs behaviour intact when layout is side/top', () => {
    act(() => root.unmount());
    root = createRoot(container);
    render({ layout: 'side', scope: 'all' });
    expect(container.querySelector('.app-sidebar')?.getAttribute('data-layout')).toBe('side');
    expect(container.querySelectorAll('[data-testid="sidebar-project-group"]').length).toBeGreaterThan(0);
    expect(container.querySelector('[data-testid="sidebar-inbox"]')).toBeNull();
    // T73: the sidebar never renders an Open-tabs section (tabs moved to the
    // compact workbench strip / Top tabs bar).
    expect(container.querySelector('.sidebar-tabs')).toBeNull();
    act(() => root.unmount());
    root = createRoot(container);
    render({ layout: 'side', scope: 'all' });
    expect(container.querySelector('.session-section-label')?.textContent).toBe('Session');
  });
});

describe('Sidebar — Inbox remembered groups + lazy new-thread draft (T71)', () => {
  const toggle = (id: string) =>
    container.querySelector<HTMLButtonElement>(`[data-inbox-group-toggle="${id}"]`)!;
  const draftCard = () =>
    container.querySelector<HTMLButtonElement>('[data-testid="inbox-draft-row-new"]');

  it('gives every group a chevron toggle, remembers collapse, and auto-reveals on navigation', () => {
    render();
    for (const id of ['drafts', 'needs', 'working', 'pinned', 'recent']) {
      expect(toggle(id).getAttribute('aria-expanded')).toBe('true');
      expect(toggle(id).getAttribute('aria-controls')).toBe(`inbox-group-${id}-rows`);
    }
    expect(toggle('archived').getAttribute('aria-expanded')).toBe('false');
    const recentCount = groupCount('recent');
    expect(recentCount.length).toBeGreaterThan(0);

    act(() => toggle('recent').click());
    expect(toggle('recent').getAttribute('aria-expanded')).toBe('false');
    expect(rowIds('recent')).toEqual([]);
    // The header (name + count) stays visible when collapsed.
    expect(section('recent')?.querySelector('.inbox-group-name')?.textContent).toBe('Recent');
    expect(groupCount('recent')).toBe(recentCount);
    expect(JSON.parse(window.localStorage.getItem('truongcode.ui.sidebarCollapsed.v1') ?? '{}')).toEqual({
      version: 1,
      projects: [],
      inbox: ['archived', 'recent'],
    });

    // Remount: Recent is still collapsed; other groups keep their state.
    act(() => root.unmount());
    root = createRoot(container);
    render();
    expect(toggle('recent').getAttribute('aria-expanded')).toBe('false');
    expect(rowIds('recent')).toEqual([]);
    expect(toggle('needs').getAttribute('aria-expanded')).toBe('true');

    // Navigating to a session whose group is collapsed reveals that group.
    render({ activeSessionId: 'recent-1' });
    expect(toggle('recent').getAttribute('aria-expanded')).toBe('true');
    expect(rowIds('recent')).toContain('recent-1');
    expect(inboxRow('recent-1')?.getAttribute('aria-current')).toBe('true');
    expect(JSON.parse(window.localStorage.getItem('truongcode.ui.sidebarCollapsed.v1') ?? '{}').inbox).toEqual([
      'archived',
    ]);

    // Collapsing the group holding the active session is allowed and persists.
    act(() => toggle('recent').click());
    expect(toggle('recent').getAttribute('aria-expanded')).toBe('false');
    expect(rowIds('recent')).toEqual([]);
    // A later navigation back into Recent reveals it again.
    render({ activeSessionId: 'needs-unread' });
    render({ activeSessionId: 'recent-1' });
    expect(toggle('recent').getAttribute('aria-expanded')).toBe('true');
  });

  it('renders a started new-thread draft card without text (staged content/flags) and never for an untouched draft', () => {
    const props = render({
      activeSessionId: null,
      drafts: {},
      newThreadDraft: {
        text: '',
        imageCount: 1,
        quoteCount: 0,
        flags: ['Accept edits'],
        active: true,
        projectName: 'aurora',
      },
    });
    expect(section('drafts')).not.toBeNull();
    const card = draftCard()!;
    expect(card.querySelector('.inbox-row-title')?.textContent).toBe('New thread draft');
    expect(card.querySelector('[data-testid="inbox-draft-flags"]')?.textContent).toBe('Accept edits');
    expect(card.classList.contains('is-active')).toBe(true);
    expect(card.getAttribute('aria-current')).toBe('true');
    expect(card.getAttribute('title')).toContain('Draft in aurora');
    act(() => card.click());
    expect(props.onOpenNewThreadDraft).toHaveBeenCalledTimes(1);

    // Untouched new thread: no draft row, no Drafts group, no sidebar row.
    render({ activeSessionId: null, drafts: {}, newThreadDraft: null });
    expect(draftCard()).toBeNull();
    expect(section('drafts')).toBeNull();
    expect(container.querySelector('[data-testid="sidebar-new-thread-draft"]')).toBeNull();

    // Text-only drafts (and the T66 `drafts.new` fallback) show the snippet.
    render({
      activeSessionId: 'needs-unread',
      drafts: { 'session:draft-session': 'Finish the release notes', new: 'Saved new-thread text' },
      newThreadDraft: {
        text: 'Saved new-thread text',
        imageCount: 0,
        quoteCount: 0,
        flags: [],
        active: false,
        projectName: 'aurora',
      },
    });
    expect(draftCard()?.querySelector('.inbox-row-title')?.textContent).toBe('Saved new-thread text');
    expect(draftCard()?.classList.contains('is-active')).toBe(false);
  });

  it('collapsing Drafts hides the new-thread draft card until expanded (state remembered)', () => {
    render({
      activeSessionId: null,
      drafts: {},
      newThreadDraft: {
        text: '',
        imageCount: 0,
        quoteCount: 1,
        flags: ['Model: Haiku'],
        active: true,
        projectName: 'aurora',
      },
    });
    expect(draftCard()).not.toBeNull();
    act(() => toggle('drafts').click());
    expect(toggle('drafts').getAttribute('aria-expanded')).toBe('false');
    expect(draftCard()).toBeNull();
    act(() => toggle('drafts').click());
    expect(toggle('drafts').getAttribute('aria-expanded')).toBe('true');
    expect(draftCard()).not.toBeNull();
  });

  it('shares the current project name, counts and independent choice flags across renamed draft rows', () => {
    const props = render({
      activeSessionId: null,
      newThreadDraft: {
        text: '', imageCount: 1, fileCount: 2, quoteCount: 1, projectName: 'aurora', active: true,
        flags: ['Model: Example', 'Model: Example', '2 files', ''],
      },
      projectNames: new Map([[AURORA, 'Night shift'], [BOREALIS, 'Evening']]),
    });
    const card = draftCard()!;
    expect(card.title).toBe('New thread draft · 1 image · 2 files · 1 quote · Model: Example — Draft in Night shift');
    expect(card.querySelector('[data-testid="inbox-draft-flags"]')?.textContent).toBe('Model: Example');
    expect(card.querySelector('.inbox-row-choice')?.textContent).toBe('1 image · 2 files · 1 quote · Model: Example');
    expect(card.querySelector('[data-testid="inbox-draft-count"]')?.textContent).toBe('4');
    expect(card.querySelector('[data-testid="inbox-draft-count"]')?.getAttribute('aria-hidden')).toBe('true');
    expect(card.getAttribute('aria-description')).toBe('Open the draft');
    expect(card.getAttribute('aria-current')).toBe('true');
    expect(card.dataset.projectPath).toBe(AURORA);
    expect(inboxRow('recent-1')?.title).toContain('Night shift');
    expect(inboxRow('b-recent')?.title).toContain('Evening');
    expect(inboxRow('b-recent')?.dataset.projectPath).toBe(BOREALIS);
    const saved = container.querySelector<HTMLButtonElement>('[data-testid="inbox-draft-row-draft-session"]')!;
    expect(saved.title).toContain('Night shift');
    act(() => { saved.click(); card.click(); });
    expect(props.onSelectSession).toHaveBeenCalledWith('draft-session');
    expect(props.onOpenNewThreadDraft).toHaveBeenCalledTimes(1);
    render({ ...props, projectNames: new Map([[AURORA, 'Morning']]) });
    expect(draftCard()?.title).toContain('Draft in Morning');
    expect(inboxRow('b-recent')?.title).toContain('borealis');
  });
});

describe('Inbox — T78 background Stop pending state', () => {
  it('shows Stopping… on the targeted Working row only (accessible + visible)', () => {
    render({ runningSessionIds: ['working', 'recent-1'], stoppingSessionIds: ['working'] });
    const targeted = inboxRow('working')!;
    expect(targeted.getAttribute('data-running')).toBe('true');
    expect(targeted.getAttribute('data-stopping')).toBe('true');
    expect(targeted.classList.contains('is-stopping')).toBe(true);
    expect(targeted.querySelector('[data-testid="inbox-stopping-working"]')?.textContent).toBe(
      'Stopping…',
    );
    expect(targeted.querySelector('[data-testid="inbox-running-working"]')?.getAttribute('title')).toBe(
      'Stopping…',
    );
    expect(targeted.getAttribute('title')).toContain('Stopping…');
    const other = inboxRow('recent-1')!;
    expect(other.getAttribute('data-running')).toBe('true');
    expect(other.getAttribute('data-stopping')).toBeNull();
    expect(other.textContent).not.toContain('Stopping…');
    expect(other.getAttribute('title')).toContain('Running');
  });

  it('clears the pending label when the session is no longer running', () => {
    render({ runningSessionId: null, runningSessionIds: [], stoppingSessionIds: ['working'] });
    expect(inboxRow('working')?.getAttribute('data-stopping')).toBeNull();
    expect(container.textContent).not.toContain('Stopping…');
  });
});
