// T66 pure Inbox model tests: grouping priority, per-session dedupe, overlay
// filtering, ordering, caps, draft previews, unseen navigation and cycling.
import { describe, expect, it } from 'vitest';
import type { HomeOverview, HomeSession, ProjectDto, SessionDto } from '../contract';
import {
  INBOX_ARCHIVED_LIMIT,
  INBOX_DRAFT_LIMIT,
  INBOX_DRAFT_SNIPPET_LENGTH,
  INBOX_RECENT_LIMIT,
  buildInboxModel,
  cycleUnseenId,
  inboxDraftSnippet,
  inboxGroupForSession,
  inboxIsCaughtUp,
  inboxRowCount,
  resolveInboxWaitingSignals,
  unseenIdsOf,
  type InboxInput,
  type InboxWaitingSignal,
} from '../lib/inbox';

const NOW = 1_800_000_000_000;
const MIN = 60_000;
const AURORA = '/work/aurora';
const BOREALIS = '/work/borealis';
const CINDER = '/work/cinder';

const PROJECTS: ProjectDto[] = [
  { path: AURORA, name: 'aurora', session_count: 10, updated_at: NOW },
  { path: BOREALIS, name: 'borealis', session_count: 5, updated_at: NOW - 5 * MIN },
  { path: CINDER, name: 'cinder', session_count: 1, updated_at: NOW - 9 * MIN },
];

function session(overrides: Partial<SessionDto> = {}): SessionDto {
  return {
    id: 'a-1',
    parent_id: null,
    title: 'Aurora one',
    mode: 'build',
    model_id: 'muse-ember-1.1',
    created_at: NOW - 60 * MIN,
    updated_at: NOW - MIN,
    ...overrides,
  };
}

function home(workspacePath: string, overrides: Partial<HomeSession> = {}): HomeSession {
  return { ...session(overrides), workspace_path: workspacePath };
}

function overview(sessions: HomeSession[], projects: ProjectDto[] = PROJECTS): HomeOverview {
  return { workspace_path: AURORA, projects, sessions };
}

function input(overrides: Partial<InboxInput> = {}): InboxInput {
  return {
    sessions: [],
    overview: null,
    projects: PROJECTS,
    workspacePath: AURORA,
    pinnedIds: [],
    archivedIds: [],
    unreadIds: [],
    mutedIds: [],
    hiddenIds: [],
    pendingDeletedIds: [],
    waiting: [],
    activeSessionId: null,
    runningSessionId: null,
    drafts: {},
    newThreadDraft: null,
    ...overrides,
  };
}

/** Build an overview row in another workspace (top-level, newest first). */
const OTHER = (id: string, path = BOREALIS, overrides: Partial<HomeSession> = {}) =>
  home(path, { id, title: `Thread ${id}`, updated_at: NOW - 2 * MIN, ...overrides });

describe('inboxDraftSnippet', () => {
  it('takes the first non-empty line, collapses whitespace and caps the length', () => {
    expect(inboxDraftSnippet('\n\n  Fix   the   build  \nsecond line')).toBe('Fix the build');
    expect(inboxDraftSnippet('one\ntwo')).toBe('one');
    expect(inboxDraftSnippet('   \n\t\n')).toBe('');
    expect(inboxDraftSnippet('')).toBe('');
    const long = 'x'.repeat(200);
    const snippet = inboxDraftSnippet(long);
    expect(snippet.length).toBe(INBOX_DRAFT_SNIPPET_LENGTH);
    expect(snippet.endsWith('…')).toBe(true);
    expect(inboxDraftSnippet(long, 10)).toBe('xxxxxxxxx…');
    expect(inboxDraftSnippet('\r\nWindows line\r\nnext')).toBe('Windows line');
  });
});

describe('buildInboxModel — grouping and priority', () => {
  it('limits Needs attention to requests without dropping or reordering unseen rows within a group', () => {
    const ids = ['draft', 'approved', 'question', 'newest', 'pin', 'working', 'archived', 'muted', 'hidden', 'deleted'];
    const sessions = ids.map((id, i) => session({ id, updated_at: NOW - i * MIN }));
    const data = input({
      sessions, unreadIds: ids, archivedIds: ['archived', 'question'], mutedIds: ['muted'],
      pinnedIds: ['working', 'pin'], runningSessionIds: ['working', 'draft'],
      hiddenIds: ['hidden'], pendingDeletedIds: ['deleted'], drafts: { 'session:draft': 'Unsent' },
      waiting: [
        { sessionId: 'draft', kind: 'question' }, { sessionId: 'question', kind: 'question' },
        { sessionId: 'approved', kind: 'approval' }, { sessionId: 'deleted', kind: 'approval' },
        { sessionId: 'hidden', kind: 'question' }, { sessionId: 'stale', kind: 'question' },
      ],
    });
    const defaults = buildInboxModel(data);
    expect(buildInboxModel({ ...data, needsAttentionOnly: false })).toEqual(defaults);
    expect(unseenIdsOf(defaults)).toEqual(['draft', 'question', 'approved', 'newest', 'pin', 'working', 'archived']);
    const filtered = buildInboxModel({ ...data, needsAttentionOnly: true });
    expect(filtered.needs.map(row => row.session.id)).toEqual(['question', 'approved']);
    expect(filtered.needs.map(row => row.waiting)).toEqual(['question', 'approval']);
    expect(filtered.drafts).toMatchObject([{ sessionId: 'draft', waiting: 'question', unread: true }]);
    expect(filtered.working).toMatchObject([{ session: { id: 'working' }, pinned: true, unread: true }]);
    expect(filtered.pinned).toMatchObject([{ session: { id: 'pin' }, unread: true }]);
    expect(filtered.recent.map(row => row.session.id)).toEqual(['newest', 'muted']);
    expect(filtered.archived).toMatchObject([{ session: { id: 'archived' }, unread: true }]);
    const unseen = unseenIdsOf(filtered);
    expect(unseen).toEqual(['draft', 'question', 'approved', 'working', 'pin', 'newest', 'archived']);
    expect(inboxRowCount(filtered)).toBe(8);
    expect(cycleUnseenId(unseen, 'approved', 'next')).toBe('working');
    expect(cycleUnseenId(unseen, 'draft', 'previous')).toBe('archived');
    expect(cycleUnseenId(unseen, 'archived', 'next')).toBe('draft');
    expect(buildInboxModel(data)).toEqual(defaults);
  });

  it('removes resolved requests, leaves archived unread alone and never revives a stale draft owner', () => {
    const old = session({ id: 'active' });
    const data = input({
      needsAttentionOnly: true, sessions: [{ ...old, created_at: old.created_at + 1 }],
      unreadIds: ['active', 'foreign'], overview: overview([OTHER('foreign')]),
      sessionAttachments: new Map([
        ['active', { workspace: AURORA, created: old.created_at, imageCount: 1, fileCount: 0, quoteCount: 0 }],
        ['foreign', { workspace: AURORA, created: old.created_at, imageCount: 1, fileCount: 0, quoteCount: 0 }],
      ]),
    });
    const waiting = buildInboxModel({ ...data, waiting: [{ sessionId: 'active', kind: 'question' }] });
    expect(inboxGroupForSession(waiting, 'active')).toBe('needs');
    const resolved = buildInboxModel(data);
    expect(resolved.drafts).toEqual([]);
    expect(resolved.needs).toEqual([]);
    expect(inboxGroupForSession(resolved, 'active')).toBe('recent');
    expect(unseenIdsOf(resolved)).toEqual(['active', 'foreign']);
    expect(inboxIsCaughtUp(resolved)).toBe(false);
    const archived = buildInboxModel({ ...data, unreadIds: ['active'], archivedIds: ['active'] });
    expect(inboxIsCaughtUp(archived)).toBe(true);
    expect(unseenIdsOf(archived)).toEqual(['active']);
  });

  it('keeps a files-only root in Drafts with its chat title and without leaking counts to a replacement', () => {
    const root = session();
    const tray = { workspace: AURORA, created: root.created_at, imageCount: 1, fileCount: 2, quoteCount: 1 };
    const state = input({ sessions: [root], sessionAttachments: new Map([[root.id, tray]]), unreadIds: [root.id] });
    const result = buildInboxModel(state);
    expect(result.drafts).toHaveLength(1);
    expect(result.drafts[0]).toMatchObject({
      sessionId: root.id, snippet: root.title, draft: '', attachments: { total: 4, label: '1 image · 2 files · 1 quote' },
    });
    expect(result.needs).toEqual([]);
    expect(unseenIdsOf(result)).toEqual([root.id]);
    for (const override of [
      { sessions: [session({ created_at: root.created_at + 1 })] },
      { sessions: [root, session({ created_at: root.created_at + 1 })] },
      { sessions: [session({ parent_id: 'child' })] },
      { workspacePath: BOREALIS }, { sessions: [], overview: overview([home(AURORA)]) },
      { pendingDeletedIds: [root.id] }, { archivedIds: [root.id] }, { hiddenIds: [root.id] },
    ]) {
      expect(buildInboxModel({ ...state, ...override }).drafts).toEqual([]);
    }
    const text = buildInboxModel({ ...state, drafts: { 'session:a-1': 'Existing text' } });
    expect(text.drafts[0]).toMatchObject({ snippet: 'Existing text', attachments: { total: 4, label: '1 image · 2 files · 1 quote' } });
  });

  it('partitions sessions into Drafts → Needs → Working → Pinned → Recent → Archived, once each', () => {
    const board = [
      session({ id: 'draft', title: 'Draft thread', updated_at: NOW - 1 * MIN }),
      session({ id: 'waiting', title: 'Waiting thread', updated_at: NOW - 2 * MIN }),
      session({ id: 'unread', title: 'Unread thread', updated_at: NOW - 3 * MIN }),
      session({ id: 'running', title: 'Running thread', updated_at: NOW - 4 * MIN }),
      session({ id: 'pinned', title: 'Pinned thread', updated_at: NOW - 5 * MIN }),
      session({ id: 'recent', title: 'Recent thread', updated_at: NOW - 6 * MIN }),
      session({ id: 'archived', title: 'Archived thread', updated_at: NOW - 7 * MIN }),
    ];
    const model = buildInboxModel(
      input({
        sessions: board,
        drafts: { 'session:draft': 'Finish the release notes' },
        unreadIds: ['unread'],
        waiting: [{ sessionId: 'waiting', kind: 'approval' }],
        runningSessionId: 'running',
        pinnedIds: ['pinned'],
        archivedIds: ['archived'],
      }),
    );
    expect(model.drafts.map((d) => d.sessionId)).toEqual(['draft']);
    expect(model.needs.map((r) => r.session.id)).toEqual(['waiting', 'unread']);
    expect(model.working.map((r) => r.session.id)).toEqual(['running']);
    expect(model.pinned.map((r) => r.session.id)).toEqual(['pinned']);
    expect(model.recent.map((r) => r.session.id)).toEqual(['recent']);
    expect(model.archived.map((r) => r.session.id)).toEqual(['archived']);
    // Every session appears exactly once across the groups.
    const all = [
      ...model.drafts.flatMap((d) => (d.sessionId ? [d.sessionId] : [])),
      ...model.needs,
      ...model.working,
      ...model.pinned,
      ...model.recent,
      ...model.archived,
    ].map((row) => (typeof row === 'string' ? row : row.session.id));
    expect(new Set(all).size).toBe(all.length);
    expect(all).toHaveLength(board.length);
    expect(model.sessionCount).toBe(board.length);
    expect(model.empty).toBe(false);
  });

  it('gives Drafts top priority even over waiting/unread/running/pinned/archived state', () => {
    const model = buildInboxModel(
      input({
        sessions: [
          session({ id: 'd1', updated_at: NOW - 1 * MIN }),
          session({ id: 'd2', updated_at: NOW - 2 * MIN }),
          session({ id: 'd3', updated_at: NOW - 3 * MIN }),
        ],
        drafts: {
          'session:d1': 'draft one',
          'session:d2': 'draft two',
          'session:d3': 'draft three',
        },
        unreadIds: ['d1'],
        waiting: [{ sessionId: 'd2', kind: 'question' }],
        runningSessionId: 'd3',
        pinnedIds: ['d2'],
        archivedIds: ['d3'],
      }),
    );
    expect(model.drafts.map((d) => d.sessionId)).toEqual(['d1', 'd2', 'd3']);
    // The draft rows keep the session state for badges / unseen navigation.
    const byId = Object.fromEntries(model.drafts.map((d) => [d.sessionId, d]));
    expect(byId.d1?.unread).toBe(true);
    expect(byId.d2?.waiting).toBe('question');
    expect(byId.d3?.running).toBe(true);
    expect(byId.d3?.archived).toBe(true);
    expect(model.needs).toEqual([]);
    expect(model.working).toEqual([]);
    expect(model.pinned).toEqual([]);
    expect(model.recent).toEqual([]);
    expect(model.archived).toEqual([]);
    // Unseen still includes the draft-bearing unread/waiting sessions.
    expect(unseenIdsOf(model)).toEqual(['d1', 'd2']);
  });

  it('orders Needs attention with waiting first (approval over question), then unread, newest first', () => {
    const model = buildInboxModel(
      input({
        sessions: [
          session({ id: 'u-old', updated_at: NOW - 30 * MIN }),
          session({ id: 'u-new', updated_at: NOW - 2 * MIN }),
          session({ id: 'q', updated_at: NOW - 10 * MIN }),
          session({ id: 'a', updated_at: NOW - 20 * MIN }),
        ],
        unreadIds: ['u-old', 'u-new'],
        waiting: [
          { sessionId: 'q', kind: 'question' },
          { sessionId: 'a', kind: 'approval' },
        ],
      }),
    );
    expect(model.needs.map((r) => r.session.id)).toEqual(['a', 'q', 'u-new', 'u-old']);
    expect(model.needs.map((r) => r.waiting)).toEqual(['approval', 'question', null, null]);
  });

  it('dedupes approval over question for the same root and handles subagent attribution upstream', () => {
    const waiting: InboxWaitingSignal[] = [
      { sessionId: 'a-1', kind: 'question' },
      { sessionId: 'a-1', kind: 'approval' },
    ];
    const model = buildInboxModel(input({ sessions: [session({ id: 'a-1' })], waiting }));
    expect(model.needs[0]?.waiting).toBe('approval');
    expect(model.needs).toHaveLength(1);
  });

  it('puts a running+unread session in Needs attention, running-only in Working, and archived runs in Archived', () => {
    const unreadRun = buildInboxModel(
      input({
        sessions: [session({ id: 'run-unread', updated_at: NOW - 1 * MIN })],
        unreadIds: ['run-unread'],
        runningSessionId: 'run-unread',
      }),
    );
    expect(unreadRun.needs.map((r) => r.session.id)).toEqual(['run-unread']);
    expect(unreadRun.needs[0]?.running).toBe(true);
    expect(unreadRun.working).toEqual([]);

    const model = buildInboxModel(
      input({
        sessions: [
          session({ id: 'run', updated_at: NOW - 2 * MIN }),
          session({ id: 'run-archived', updated_at: NOW - 3 * MIN }),
        ],
        runningSessionId: 'run',
        archivedIds: ['run-archived'],
      }),
    );
    expect(model.needs).toEqual([]);
    expect(model.working.map((r) => r.session.id)).toEqual(['run']);
    expect(model.working[0]?.running).toBe(true);
    // Archived + running (not waiting/unread/drafted) falls through to Archived.
    expect(model.archived.map((r) => r.session.id)).toEqual(['run-archived']);
  });

  it('lists pinned in pin order after Working, and pinned unread sessions in Needs attention', () => {
    const model = buildInboxModel(
      input({
        sessions: [
          session({ id: 'p1', updated_at: NOW - 1 * MIN }),
          session({ id: 'p2', updated_at: NOW - 2 * MIN }),
          session({ id: 'p3', updated_at: NOW - 3 * MIN }),
          session({ id: 'p-unread', updated_at: NOW - 4 * MIN }),
        ],
        pinnedIds: ['p3', 'p1', 'missing', 'p-unread', 'p2'],
        unreadIds: ['p-unread'],
        archivedIds: ['p2'],
      }),
    );
    expect(model.needs.map((r) => r.session.id)).toEqual(['p-unread']);
    expect(model.pinned.map((r) => r.session.id)).toEqual(['p3', 'p1']);
    // An archived id in pinnedIds is not pinned; a missing id is ignored.
    expect(model.archived.map((r) => r.session.id)).toEqual(['p2']);
  });

  it('sorts Recent newest first by updated, created, then id and returns the full list', () => {
    const sessions = Array.from({ length: 12 }, (_, index) =>
      session({
        id: `s-${String(index).padStart(2, '0')}`,
        updated_at: NOW - index * MIN,
        created_at: NOW - index * MIN,
      }),
    );
    const model = buildInboxModel(input({ sessions }));
    expect(model.recent).toHaveLength(12);
    expect(model.recent.map((r) => r.session.id)).toEqual(
      sessions.map((s) => s.id),
    );
    expect(INBOX_RECENT_LIMIT).toBe(8);
    // Ties fall back to created_at desc, then id.
    const tied = buildInboxModel(
      input({
        sessions: [
          session({ id: 'b', updated_at: NOW, created_at: NOW - 5 * MIN }),
          session({ id: 'a', updated_at: NOW, created_at: NOW - 5 * MIN }),
          session({ id: 'c', updated_at: NOW, created_at: NOW - 2 * MIN }),
        ],
      }),
    );
    expect(tied.recent.map((r) => r.session.id)).toEqual(['c', 'a', 'b']);
  });

  it('sorts Archived newest first and surfaces archived waiting threads in Needs attention', () => {
    const model = buildInboxModel(
      input({
        sessions: [
          session({ id: 'ar-old', updated_at: NOW - 9 * MIN }),
          session({ id: 'ar-new', updated_at: NOW - 1 * MIN }),
          session({ id: 'ar-wait', updated_at: NOW - 30 * MIN }),
          session({ id: 'ar-unread', updated_at: NOW - 2 * MIN }),
        ],
        archivedIds: ['ar-old', 'ar-new', 'ar-wait', 'ar-unread'],
        unreadIds: ['ar-unread', 'ar-wait'],
        waiting: [{ sessionId: 'ar-wait', kind: 'question' }],
      }),
    );
    expect(model.needs.map((r) => r.session.id)).toEqual(['ar-wait']);
    // Archived unread stays in Archived (only waiting archived threads surface).
    expect(model.archived.map((r) => r.session.id)).toEqual(['ar-new', 'ar-unread', 'ar-old']);
  });

  it('excludes children, hidden and pending-deleted threads; keeps the open hidden thread', () => {
    const model = buildInboxModel(
      input({
        sessions: [
          session({ id: 'top', updated_at: NOW - 1 * MIN }),
          session({ id: 'child', parent_id: 'top', updated_at: NOW - 2 * MIN }),
          session({ id: 'hidden', updated_at: NOW - 3 * MIN }),
          session({ id: 'deleting', updated_at: NOW - 4 * MIN }),
          session({ id: 'active-hidden', updated_at: NOW - 5 * MIN }),
        ],
        hiddenIds: ['hidden', 'active-hidden'],
        pendingDeletedIds: ['deleting'],
        activeSessionId: 'active-hidden',
      }),
    );
    expect(model.recent.map((r) => r.session.id)).toEqual(['top', 'active-hidden']);
    expect(model.sessionCount).toBe(2);
  });

  it('merges the active board with the overview, board wins and children are excluded', () => {
    const model = buildInboxModel(
      input({
        sessions: [
          session({ id: 'brand-new', title: 'Brand new board thread', updated_at: NOW }),
          session({ id: 'shared', title: 'Board wins', updated_at: NOW - 2 * MIN }),
        ],
        overview: overview([
          home(AURORA, { id: 'shared', title: 'Stale overview title', updated_at: NOW - 9 * MIN }),
          home(AURORA, { id: 'child-in-overview', parent_id: 'shared', title: 'Child' }),
          OTHER('b-1', BOREALIS, { updated_at: NOW - 3 * MIN }),
          OTHER('c-1', CINDER, { updated_at: NOW - 4 * MIN }),
        ]),
      }),
    );
    expect(model.sessionCount).toBe(4);
    const rows = new Map(model.recent.map((r) => [r.session.id, r]));
    expect(rows.get('brand-new')?.projectName).toBe('aurora');
    expect(rows.get('shared')?.session.title).toBe('Board wins');
    expect(rows.get('shared')?.workspacePath).toBe(AURORA);
    expect(rows.get('b-1')?.projectName).toBe('borealis');
    expect(rows.get('b-1')?.workspacePath).toBe(BOREALIS);
    expect(rows.get('c-1')?.projectName).toBe('cinder');
    expect(rows.has('child-in-overview')).toBe(false);
    expect(model.recent.map((r) => r.session.id)).toEqual([
      'brand-new',
      'shared',
      'b-1',
      'c-1',
    ]);
  });

  it('names a project with no metadata by its basename (unknown workspace rows kept)', () => {
    const model = buildInboxModel(
      input({
        projects: [],
        overview: overview([OTHER('unknown-1', '/work/unknown-project')]),
      }),
    );
    expect(model.recent[0]?.projectName).toBe('unknown-project');
    expect(model.recent[0]?.workspacePath).toBe('/work/unknown-project');
  });
});

describe('buildInboxModel — overlays, drafts, caps and empty states', () => {
  it('treats muted as read for Needs attention but keeps waiting muted threads there', () => {
    const model = buildInboxModel(
      input({
        sessions: [
          session({ id: 'muted-unread', updated_at: NOW - 1 * MIN }),
          session({ id: 'muted-wait', updated_at: NOW - 2 * MIN }),
          session({ id: 'muted', updated_at: NOW - 3 * MIN }),
        ],
        unreadIds: ['muted-unread', 'muted-wait'],
        mutedIds: ['muted-unread', 'muted-wait', 'muted'],
        waiting: [{ sessionId: 'muted-wait', kind: 'question' }],
      }),
    );
    expect(model.needs.map((r) => r.session.id)).toEqual(['muted-wait']);
    expect(model.needs[0]?.waiting).toBe('question');
    expect(model.recent.map((r) => r.session.id)).toEqual(['muted-unread', 'muted']);
    expect(model.recent[0]?.unread).toBe(false);
    expect(model.recent[0]?.muted).toBe(true);
    expect(unseenIdsOf(model)).toEqual(['muted-wait']);
  });

  it('builds Drafts from non-empty session drafts, unknown/hidden sessions dropped, new-thread draft leads', () => {
    const many = Object.fromEntries(
      Array.from({ length: INBOX_DRAFT_LIMIT + 3 }, (_, index) => [
        `session:d-${String(index).padStart(2, '0')}`,
        `draft number ${index}`,
      ]),
    );
    const sessions = Array.from({ length: INBOX_DRAFT_LIMIT + 3 }, (_, index) =>
      session({ id: `d-${String(index).padStart(2, '0')}`, updated_at: NOW - index * MIN }),
    );
    const model = buildInboxModel(
      input({
        sessions,
        drafts: {
          ...many,
          'session:unknown': 'orphan draft',
          'session:hidden': 'hidden draft',
          'session:empty': '   ',
        },
        hiddenIds: ['hidden'],
        newThreadDraft: 'Start from the inbox\nwith more text',
        activeSessionId: null,
      }),
    );
    expect(model.draftsTotal).toBe(INBOX_DRAFT_LIMIT + 4);
    expect(model.drafts).toHaveLength(INBOX_DRAFT_LIMIT);
    const lead = model.drafts[0];
    expect(lead?.key).toBe('new');
    expect(lead?.sessionId).toBeNull();
    expect(lead?.snippet).toBe('Start from the inbox');
    expect(lead?.projectName).toBe('aurora');
    expect(lead?.updatedAt).toBeNull();
    // Session drafts are newest-first after the new-thread draft.
    expect(model.drafts.slice(1, 4).map((d) => d.sessionId)).toEqual(['d-00', 'd-01', 'd-02']);
    // Drafted sessions leave Recent (dedupe) and the unknown/hidden drafts do not appear.
    expect(model.drafts.some((d) => d.key === 'session:unknown')).toBe(false);
    expect(model.drafts.every((d) => d.key !== 'session:hidden')).toBe(true);
    const draftedVisible = new Set(model.drafts.flatMap((d) => (d.sessionId ? [d.sessionId] : [])));
    for (const row of model.recent) expect(draftedVisible.has(row.session.id)).toBe(false);
    expect(model.recent).toHaveLength(0);
  });

  it('omits the new-thread draft when there is no draft text (and shows only sessions)', () => {
    const model = buildInboxModel(
      input({
        sessions: [session({ id: 'a-1' })],
        newThreadDraft: '   \n  ',
        drafts: { 'session:a-1': '' },
      }),
    );
    expect(model.drafts).toEqual([]);
    expect(model.recent.map((r) => r.session.id)).toEqual(['a-1']);
  });

  it('caps Archived at 50 but reports the total, and caps the overview-sized recent list only in the UI', () => {
    const archivedSessions = Array.from({ length: INBOX_ARCHIVED_LIMIT + 7 }, (_, index) =>
      session({ id: `ar-${String(index).padStart(2, '0')}`, updated_at: NOW - index * MIN }),
    );
    const model = buildInboxModel(
      input({
        sessions: [],
        overview: overview(
          archivedSessions.map((s) => home(AURORA, s)),
        ),
        archivedIds: archivedSessions.map((s) => s.id),
      }),
    );
    expect(model.archivedTotal).toBe(INBOX_ARCHIVED_LIMIT + 7);
    expect(model.archived).toHaveLength(INBOX_ARCHIVED_LIMIT);
    expect(model.archived[0]?.session.id).toBe('ar-00');
    expect(model.archived[INBOX_ARCHIVED_LIMIT - 1]?.session.id).toBe('ar-49');
    expect(model.recent).toEqual([]);
  });

  it('reports empty for no sessions and no drafts, and caught-up when there is nothing to act on', () => {
    const empty = buildInboxModel(input());
    expect(empty.empty).toBe(true);
    expect(inboxRowCount(empty)).toBe(0);
    expect(inboxIsCaughtUp(empty)).toBe(true);

    const onlyNewDraft = buildInboxModel(input({ newThreadDraft: 'hello' }));
    expect(onlyNewDraft.empty).toBe(false);
    expect(inboxIsCaughtUp(onlyNewDraft)).toBe(false);

    const recentOnly = buildInboxModel(
      input({ sessions: [session({ id: 'r1', updated_at: NOW - 1 * MIN })] }),
    );
    expect(recentOnly.empty).toBe(false);
    expect(inboxIsCaughtUp(recentOnly)).toBe(true);

    const needsOne = buildInboxModel(
      input({ sessions: [session({ id: 'r1' })], unreadIds: ['r1'] }),
    );
    expect(inboxIsCaughtUp(needsOne)).toBe(false);
    const working = buildInboxModel(
      input({ sessions: [session({ id: 'r1' })], runningSessionId: 'r1' }),
    );
    expect(inboxIsCaughtUp(working)).toBe(false);
  });
});

describe('unseen navigation', () => {
  it('keeps older unread and waiting drafts in display order without repeating or admitting stale rows', () => {
    const chats = Array.from({ length: 12 }, (_, i) => session({ id: `d${i}`, updated_at: NOW - i * MIN }));
    const state = input({
      sessions: [...chats, session({ id: 'other' })],
      overview: overview([home(AURORA, chats[9])]),
      drafts: Object.fromEntries(chats.filter((s) => s.id !== 'd9').map((s) => [`session:${s.id}`, s.id])),
      newThreadDraft: 'Started',
      sessionAttachments: new Map([['d9', {
        workspace: AURORA, created: chats[9].created_at, imageCount: 0, fileCount: 1, quoteCount: 0,
      }]]),
      unreadIds: ['d2', 'd7', 'd8', 'd9', 'd10', 'd11', 'other'],
      mutedIds: ['d8'],
      hiddenIds: ['d10'],
      pendingDeletedIds: ['d11'],
      waiting: [{ sessionId: 'd8', kind: 'approval' }, { sessionId: 'd9', kind: 'question' }],
    });
    const model = buildInboxModel(state);
    expect(model.drafts.map((d) => d.sessionId)).toEqual([null, 'd0', 'd1', 'd2', 'd3', 'd4', 'd5', 'd6']);
    expect(model.draftOverflow.map((d) => d.sessionId)).toEqual(['d7', 'd8', 'd9']);
    expect(model.draftOverflow[2].attachments?.label).toBe('1 file');
    expect(model.draftsTotal).toBe(11);
    expect(model.needs.map((r) => r.session.id)).toEqual(['other']);
    expect(unseenIdsOf(model)).toEqual(['d2', 'd7', 'd8', 'd9', 'other']);
    expect(cycleUnseenId(unseenIdsOf(model), 'd2', 'next')).toBe('d7');
    expect(cycleUnseenId(unseenIdsOf(model), 'other', 'previous')).toBe('d9');
    expect(inboxGroupForSession(model, 'd9')).toBe('drafts');
    const moved = buildInboxModel({ ...state, workspacePath: BOREALIS });
    expect(moved.draftOverflow.map((d) => d.sessionId)).toEqual(['d7', 'd8']);
    expect(inboxGroupForSession(moved, 'd9')).toBe('needs');
  });

  const ids = ['a', 'b', 'c'];

  it('cycles next/previous with wrap-around', () => {
    expect(cycleUnseenId(ids, 'a', 'next')).toBe('b');
    expect(cycleUnseenId(ids, 'b', 'next')).toBe('c');
    expect(cycleUnseenId(ids, 'c', 'next')).toBe('a');
    expect(cycleUnseenId(ids, 'a', 'previous')).toBe('c');
    expect(cycleUnseenId(ids, 'c', 'previous')).toBe('b');
    expect(cycleUnseenId(ids, 'b', 'previous')).toBe('a');
  });

  it('enters at the first (next) or last (previous) target when the current session is not unseen', () => {
    expect(cycleUnseenId(ids, 'not-unseen', 'next')).toBe('a');
    expect(cycleUnseenId(ids, 'not-unseen', 'previous')).toBe('c');
    expect(cycleUnseenId(ids, null, 'next')).toBe('a');
    expect(cycleUnseenId(ids, null, 'previous')).toBe('c');
  });

  it('returns null when there are no unseen sessions and the sole target when already on it', () => {
    expect(cycleUnseenId([], 'a', 'next')).toBeNull();
    expect(cycleUnseenId([], null, 'previous')).toBeNull();
    expect(cycleUnseenId(['only'], 'only', 'next')).toBe('only');
    expect(cycleUnseenId(['only'], 'other', 'previous')).toBe('only');
  });

  it('orders unseen targets in Inbox display order across drafts, needs and archived waiting', () => {
    const model = buildInboxModel(
      input({
        sessions: [
          session({ id: 'recent-unread', updated_at: NOW - 1 * MIN }),
          session({ id: 'pinned-unread', updated_at: NOW - 2 * MIN }),
          session({ id: 'waiting', updated_at: NOW - 3 * MIN }),
          session({ id: 'drafted', updated_at: NOW - 4 * MIN }),
          session({ id: 'archived-wait', updated_at: NOW - 5 * MIN }),
          session({ id: 'plain', updated_at: NOW - 6 * MIN }),
          session({ id: 'muted-unread', updated_at: NOW - 7 * MIN }),
        ],
        drafts: { 'session:drafted': 'a draft' },
        unreadIds: ['recent-unread', 'pinned-unread', 'drafted', 'muted-unread'],
        mutedIds: ['muted-unread'],
        pinnedIds: ['pinned-unread'],
        waiting: [
          { sessionId: 'waiting', kind: 'approval' },
          { sessionId: 'archived-wait', kind: 'question' },
        ],
        archivedIds: ['archived-wait'],
      }),
    );
    // Drafts → Needs (waiting oldest first, then unread newest) → Archived waiting.
    expect(unseenIdsOf(model)).toEqual([
      'drafted',
      'archived-wait',
      'waiting',
      'recent-unread',
      'pinned-unread',
    ]);
    expect(model.pinned).toEqual([]);
    expect(cycleUnseenId(unseenIdsOf(model), 'pinned-unread', 'next')).toBe('drafted');
    expect(cycleUnseenId(unseenIdsOf(model), 'drafted', 'next')).toBe('archived-wait');
  });
});


describe('resolveInboxWaitingSignals (root attribution)', () => {
  it('attributes a subagent child to its root, keeps approval over question, and leaves roots intact', () => {
    const sessions = [
      session({ id: 'root-a' }),
      session({ id: 'child-a', parent_id: 'root-a' }),
      session({ id: 'root-b' }),
    ];
    const resolved = resolveInboxWaitingSignals({
      sessions,
      runningSessionId: null,
      sources: [
        { sessionId: 'child-a', kind: 'question' },
        { sessionId: 'root-a', kind: 'approval' },
        { sessionId: 'root-b', kind: 'question' },
      ],
    });
    expect(resolved).toEqual([
      { sessionId: 'root-a', kind: 'approval' },
      { sessionId: 'root-b', kind: 'question' },
    ]);
    // Question first still maps to the child's root; a later approval wins.
    expect(
      resolveInboxWaitingSignals({
        sessions,
        sources: [
          { sessionId: 'child-a', kind: 'question' },
          { sessionId: 'child-a', kind: 'approval' },
        ],
      }),
    ).toEqual([{ sessionId: 'root-a', kind: 'approval' }]);
  });

  it('uses verified off-board owners without inferring a new one for rejected requests', () => {
    const sessions = [session({ id: 'replaced' }), session({ id: 'local' })];
    expect(resolveInboxWaitingSignals({
      sessions, runningSessionId: 'local',
      sources: [
        { sessionId: 'worker', kind: 'question', verifiedRoot: 'foreign' },
        { sessionId: 'nested', kind: 'approval', verifiedRoot: 'foreign' },
        { sessionId: 'replaced', kind: 'question', verifiedRoot: null },
        { sessionId: 'unknown', kind: 'approval', verifiedRoot: null },
        { sessionId: 'direct', kind: 'question', verifiedRoot: 'direct' },
      ],
    })).toEqual([{ sessionId: 'foreign', kind: 'approval' }, { sessionId: 'direct', kind: 'question' }]);
  });

  it('attributes an off-board child of the running turn (T64) to the running root, but never invents one when idle', () => {
    const sessions = [session({ id: 'root-a' }), session({ id: 'root-b' })];
    // Another workspace's running child is not in the displayed board list.
    const resolved = resolveInboxWaitingSignals({
      sessions,
      runningSessionId: 'root-b',
      sources: [{ sessionId: 'other-workspace-child', kind: 'approval' }],
    });
    expect(resolved).toEqual([{ sessionId: 'root-b', kind: 'approval' }]);
    // With no running turn an unknown id maps to itself (callers never drop it silently).
    expect(
      resolveInboxWaitingSignals({
        sessions,
        runningSessionId: null,
        sources: [{ sessionId: 'unknown', kind: 'question' }],
      }),
    ).toEqual([{ sessionId: 'unknown', kind: 'question' }]);
    // A known board id is never re-attributed to the running session.
    expect(
      resolveInboxWaitingSignals({
        sessions,
        runningSessionId: 'root-b',
        sources: [{ sessionId: 'root-a', kind: 'question' }],
      }),
    ).toEqual([{ sessionId: 'root-a', kind: 'question' }]);
  });
});


describe('T71 new-thread draft + Inbox group lookup', () => {
  it('shows a started new-thread draft row even without text, with flags and the fallback title', () => {
    const model = buildInboxModel(
      input({
        sessions: [],
        overview: null,
        newThreadDraft: '',
        newThreadStarted: true,
        newThreadFlags: ['Accept edits', 'Model: Haiku'],
      }),
    );
    expect(model.empty).toBe(false);
    expect(model.drafts).toHaveLength(1);
    expect(model.drafts[0]).toMatchObject({
      key: 'new',
      sessionId: null,
      snippet: 'New thread draft',
      draft: '',
      flags: ['Accept edits', 'Model: Haiku'],
      projectName: 'aurora',
    });
    // The old default (no newThreadStarted) still requires non-empty text.
    const untouched = buildInboxModel(input({ sessions: [], overview: null, newThreadDraft: '  ' }));
    expect(untouched.empty).toBe(true);
    expect(untouched.drafts).toEqual([]);
  });

  it('maps a session id to the section it currently appears in (for auto-reveal)', () => {
    const model = buildInboxModel(
      input({
        sessions: [
          session({ id: 'unread', title: 'Unread' }),
          session({ id: 'pinned', title: 'Pinned' }),
          session({ id: 'recent', title: 'Recent' }),
          session({ id: 'archived', title: 'Archived' }),
          session({ id: 'drafted', title: 'Drafted' }),
        ],
        overview: null,
        unreadIds: ['unread'],
        pinnedIds: ['pinned'],
        archivedIds: ['archived'],
        drafts: { 'session:drafted': 'half typed' },
      }),
    );
    expect(inboxGroupForSession(model, 'unread')).toBe('needs');
    expect(inboxGroupForSession(model, 'pinned')).toBe('pinned');
    expect(inboxGroupForSession(model, 'recent')).toBe('recent');
    expect(inboxGroupForSession(model, 'archived')).toBe('archived');
    expect(inboxGroupForSession(model, 'drafted')).toBe('drafts');
    expect(inboxGroupForSession(model, 'missing')).toBeNull();
    expect(inboxGroupForSession(model, '')).toBeNull();
  });
});
