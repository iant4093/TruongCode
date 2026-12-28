// @vitest-environment jsdom
import { afterEach, expect, it, vi } from 'vitest';

const a = '1'.repeat(64);
const b = '1'.repeat(63) + '2';
const workspace = '/projects/example';
const session = '50000000-1000-4000-8000-000000000001';

afterEach(() => {
  vi.unstubAllGlobals();
  vi.resetModules();
  localStorage.clear();
});

async function start(namespace: string | null) {
  // Simulate an independent document with its own module graph and the
  // same localStorage, IndexedDB and Web Lock manager.
  vi.resetModules();
  const scope = await import('../lib/historyNamespace');
  await scope.bindHistoryStorage(async () => namespace);
  return scope;
}

it.each([undefined, 0, false, {}, [a], '', 'null', 'history/alpha.db', 'a'.repeat(63),
  'a'.repeat(65), 'A'.repeat(64), 'g'.repeat(64), a + '\n'])(
  'keeps storage inaccessible after an invalid namespace %#', async invalid => {
    const scope = await import('../lib/historyNamespace');
    await expect(scope.bindHistoryStorage(async () => invalid)).rejects.toThrow();
    expect(() => scope.historyKey('draft')).toThrow();
    await expect(scope.bindHistoryStorage(async () => null)).rejects.toThrow();
  },
);

it('never selects default storage on a native eager import or an unresolved or failed request', async () => {
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  const scope = await import('../lib/historyNamespace');
  expect(() => scope.historyKey('draft')).toThrow();
  let fail!: (error: Error) => void;
  const waiting = scope.bindHistoryStorage(() => new Promise((_, reject) => { fail = reject; }));
  expect(() => scope.historyKey('draft')).toThrow();
  await expect(scope.bindHistoryStorage(async () => a)).rejects.toThrow();
  fail(new Error('failed'));
  await expect(waiting).rejects.toThrow();
  expect(() => scope.historyKey('draft')).toThrow();
});

async function keyInventory(namespace: string | null) {
  const scope = await start(namespace);
  const owners = await Promise.all([
    import('../lib/accessMode'), import('../lib/closedTabHistory'), import('../lib/drafts'),
    import('../lib/editorPreference'), import('../lib/fileTabs'), import('../lib/followups'),
    import('../lib/modelRecents'), import('../lib/newThreadDraft'), import('../lib/preferences'),
    import('../lib/projectIcons'), import('../lib/projectNames'), import('../lib/readerWidth'),
    import('../lib/reviewComments'), import('../lib/reviewLayout'), import('../lib/reviewRecovery'),
    import('../lib/sessionState'), import('../lib/sidebarCollapse'), import('../lib/sidebarLayout'),
    import('../lib/sourceComments'), import('../lib/tabSections'), import('../lib/terminal'),
    import('../lib/transcriptPlaceStore'), import('../lib/workspaceDock'), import('../lib/workspaceDrafts'),
    import('../lib/worktreeChoice'),
  ]);
  const entries = owners.flatMap(module => Object.entries(module).flatMap(([name, value]) =>
    typeof value === 'string' && /^(truongcode\.|tc\.)/.test(value) ? [[name, value] as const] : []));
  expect(entries.length).toBe(32);
  expect(new Set(entries.map(([, name]) => name)).size).toBe(32);
  return { scope, keys: new Map(entries) };
}

it('keeps each original key for default history only and applies the same prefix to every other store', async () => {
  const ordinary = await keyInventory(null);
  const first = await keyInventory(a);
  const second = await keyInventory(b);
  expect(ordinary.keys.get('PREFS_STORAGE_KEY')).toBe('truongcode.ui.preferences.v2');
  expect(ordinary.keys.get('TERMINAL_HEIGHT_STORAGE_KEY')).toBe('tc.terminal.panel.height');
  const all = [ordinary, first, second];
  for (const current of all) {
    for (const [field, key] of ordinary.keys) {
      const scoped = current.keys.get(field)!;
      expect(scoped).toBe(current.scope.historyKey(key));
      for (const other of all) {
        expect(other.scope.currentHistoryWrite(scoped)).toBe(current === other);
      }
    }
    expect(current.scope.currentHistoryWrite(null)).toBe(true);
    await expect(current.scope.bindHistoryStorage(async () => b)).rejects.toThrow();
  }
});

async function write(namespace: string | null, text: string) {
  await start(namespace);
  const drafts = await import('../lib/drafts');
  const staged = await import('../lib/workspaceDrafts');
  const queue = await import('../lib/followups');
  const files = await import('../lib/fileTabs');
  const ui = await import('../lib/sessionState');
  const prefs = await import('../lib/preferences');
  const source = await import('../lib/sourceComments');
  const review = await import('../lib/reviewComments');
  const zoom = namespace === a ? 110 : namespace === b ? 120 : 90;

  expect(drafts.loadDrafts()).toEqual({});
  expect(drafts.loadPromptHistory()).toEqual([]);
  expect(staged.loadWorkspaceDrafts().entries).toEqual([]);
  expect(queue.loadQueueStore()).toEqual({});
  expect(files.loadFileTabs()).toEqual([]);
  expect(ui.loadSessionState().hidden).toEqual([]);
  expect(source.loadSourceComments()).toEqual([]);
  expect(review.loadReviewComments()).toEqual([]);
  expect(prefs.loadPreferences().autoAcceptPermissions).toBe(false);

  drafts.saveDrafts({ [drafts.draftStorageKey(session)]: text });
  drafts.savePromptHistory([text]);
  expect(staged.saveWorkspaceDrafts({ entries: [{ workspace, text }] })).toBe(true);
  expect(queue.saveQueueStore(queue.enqueuePrompt({}, session, text).store)).toBe(true);
  const path = text + '.ts';
  files.saveFileTabs([{ workspace, root: session, active: path, paths: [path], closed: [] }]);
  ui.saveSessionState({ ...ui.emptySessionUiState(), hidden: [text] });

  // Feed the original v1 readers. Each migration must stay in the same history.
  localStorage.setItem(prefs.LEGACY_PREFS_STORAGE_KEY, JSON.stringify({ zoom, autoAcceptPermissions: namespace === null }));
  localStorage.setItem(source.LEGACY_SOURCE_COMMENTS_KEY, JSON.stringify([{
    workspace, session, path, body: text, first: 1, last: 1, id: '1'.repeat(32), fingerprint: '2'.repeat(64),
  }]));
  const anchor = review.buildReviewAnchors(path, null, '@@ -1 +1 @@\n-before\n+after\n')[0];
  const added = review.addReviewComment([], {
    scope: { workspacePath: workspace, sessionId: session, source: 'session' }, anchor, body: text,
  }, { id: 'comment-1', now: 1000 });
  if (!added.ok) throw new Error(added.message);
  localStorage.setItem(review.REVIEW_COMMENTS_LEGACY_STORAGE_KEY, JSON.stringify(added.comments));

  return () => {
    expect(drafts.draftForSessionId(drafts.loadDrafts(), session)).toBe(text);
    expect(drafts.loadPromptHistory()).toEqual([text]);
    expect(staged.draftAt(staged.loadWorkspaceDrafts(), workspace)?.text).toBe(text);
    expect(queue.queueForSession(queue.loadQueueStore(), session).map(item => item.text)).toEqual([text]);
    expect(files.loadFileTabs()[0].active).toBe(path);
    expect(ui.loadSessionState().hidden).toEqual([text]);
    expect(source.loadSourceComments().map(note => note.body)).toEqual([text]);
    expect(review.loadReviewComments().map(note => note.body)).toEqual([text]);
    expect(prefs.loadPreferences().zoom).toBe(zoom);
    expect(JSON.parse(localStorage.getItem(prefs.PREFS_STORAGE_KEY)!).zoom).toBe(zoom);
  };
}

it('isolates existing drafts, queues, tabs, history, visibility, legacy comments and migrated settings', async () => {
  const readDefault = await write(null, 'ordinary');
  const readA = await write(a, 'first');
  const readB = await write(b, 'second');
  readB();
  readDefault();
  readA();
  await start(a);
  const drafts = await import('../lib/drafts');
  expect(drafts.loadPromptHistory()).toEqual(['first']);
  drafts.savePromptHistory([]);
  readB();
  readDefault();
});

it('uses different IndexedDB revision stores for both comment types in every history', async () => {
  const open = vi.fn(() => { throw new Error('no storage'); });
  vi.stubGlobal('indexedDB', { open });
  const names = new Set<string>();
  for (const id of [null, a, b]) {
    const { historyKey } = await start(id);
    const { withReviewRevision } = await import('../lib/reviewCommentRevision');
    for (const type of ['review', 'source'] as const) {
      const name = historyKey('truongcode.' + type + '-comments');
      names.add(name);
      const run = vi.fn();
      await expect(withReviewRevision(new AbortController().signal, run, type)).rejects.toThrow('no storage');
      expect(run).not.toHaveBeenCalled();
      expect(open).toHaveBeenLastCalledWith(name, 1);
    }
  }
  expect(names.size).toBe(6);
});

it('requests each history’s own comment locks and does not downgrade to an unlocked write', async () => {
  const { historyKey } = await start(a);
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  const request = vi.fn(async (_name: string) => { throw new Error('busy'); });
  vi.stubGlobal('navigator', { userAgent: navigator.userAgent, platform: navigator.platform, locks: { request } });
  const { act, createElement } = await import('react');
  const { createRoot } = await import('react-dom/client');
  const { useSourceCommentStorage } = await import('../lib/sourceCommentStorage');
  const { useReviewCommentStorage } = await import('../lib/reviewCommentStorage');
  const scope = { workspace, session };
  const rows: [] = [];
  const commit = vi.fn();
  let submit!: () => Promise<string | null>;
  function Comments() {
    const review = useReviewCommentStorage(scope, null, null);
    const source = useSourceCommentStorage(rows, () => rows, commit, vi.fn());
    submit = () => {
      review.write(commit);
      return source.save(rows, () => true);
    };
    return null;
  }
  const root = createRoot(document.createElement('div'));
  try {
    await act(async () => root.render(createElement(Comments)));
    await act(async () => { expect(await submit()).toContain('busy'); });
    expect(request.mock.calls.map(([key]) => key)).toEqual([
      historyKey('truongcode.ui.reviewComments.v2'), historyKey('truongcode.ui.sourceComments.v2'),
    ]);
    expect(commit).not.toHaveBeenCalled();
    expect(localStorage.length).toBe(0);
  } finally {
    act(() => root.unmount());
  }
});
