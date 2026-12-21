// T71 abandoned-empty-session hiding: keep rules (active/running/pinned/draft/
// overlay), list filtering and prune keep ids.
import { describe, expect, it } from 'vitest';
import {
  EMPTY_SESSION_TITLE,
  draftSessionIdsFromDrafts,
  emptySessionKeepIds,
  filterHiddenEmptySessions,
  hiddenEmptySessionIds,
  isEmptySessionTitle,
  pruneKeepIds,
  queuedSessionIds,
  withoutRemovedSessions,
} from '../lib/emptySessions';

describe('isEmptySessionTitle', () => {
  it('treats the host default empty title, blank text and literal Untitled as default', () => {
    expect(isEmptySessionTitle('')).toBe(true);
    expect(isEmptySessionTitle('   ')).toBe(true);
    expect(isEmptySessionTitle('Untitled')).toBe(true);
    expect(isEmptySessionTitle('untitled')).toBe(true);
    expect(isEmptySessionTitle('  UNTITLED  ')).toBe(true);
    expect(isEmptySessionTitle('Untitled session (fork)')).toBe(false);
    expect(isEmptySessionTitle('Fix the sidebar')).toBe(false);
    expect(EMPTY_SESSION_TITLE).toBe('Untitled');
  });
});

describe('empty session keep rules', () => {
  const empty = ['e-active', 'e-running', 'e-pinned', 'e-draft', 'e-archived', 'e-hidden', 'e-plain'];

  it('keeps active/running/pinned/draft/archived/hidden/unread/muted ids visible', () => {
    const keep = {
      activeSessionId: 'e-active',
      runningSessionIds: ['e-running'],
      pinnedIds: ['e-pinned'],
      draftSessionIds: ['e-draft'],
      archivedIds: ['e-archived'],
      hiddenIds: ['e-hidden'],
      unreadIds: ['e-plain'],
      mutedIds: [],
    };
    expect(new Set(emptySessionKeepIds(keep))).toEqual(
      new Set(['e-active', 'e-running', 'e-pinned', 'e-draft', 'e-archived', 'e-hidden', 'e-plain']),
    );
    expect(hiddenEmptySessionIds(empty, keep)).toEqual([]);
  });

  it('hides a zero-message candidate unless something holds it', () => {
    expect(hiddenEmptySessionIds(empty, {})).toEqual(empty);
    expect(hiddenEmptySessionIds(empty, { activeSessionId: 'e-active' })).not.toContain('e-active');
    expect(hiddenEmptySessionIds(empty, { runningSessionIds: ['e-running'] })).not.toContain(
      'e-running',
    );
    expect(hiddenEmptySessionIds(empty, { pinnedIds: ['e-pinned'] })).not.toContain('e-pinned');
    expect(hiddenEmptySessionIds(empty, { draftSessionIds: ['e-draft'] })).not.toContain('e-draft');
    // Dedupes/trims and ignores blank entries.
    expect(hiddenEmptySessionIds([' e-plain ', 'e-plain', '', 42 as unknown as string], {})).toEqual([
      'e-plain',
    ]);
  });

  it('filters hidden empties from lists while preserving order and input', () => {
    const sessions = [{ id: 'a' }, { id: 'e1' }, { id: 'b' }, { id: 'e2' }];
    expect(filterHiddenEmptySessions(sessions, ['e1'])).toEqual([{ id: 'a' }, { id: 'b' }, { id: 'e2' }]);
    expect(filterHiddenEmptySessions(sessions, [])).toEqual(sessions);
    expect(sessions).toHaveLength(4);
    expect(withoutRemovedSessions(sessions, ['e1', 'e2'])).toEqual([{ id: 'a' }, { id: 'b' }]);
    expect(withoutRemovedSessions(sessions, [])).toEqual(sessions);
  });
});

describe('draft + prune keep ids', () => {
  it('extracts session ids from non-empty session drafts only (ignores the new bucket)', () => {
    expect(
      draftSessionIdsFromDrafts({
        new: 'ephemeral new-thread draft',
        'session:s1': 'hello',
        'session:s2': '   ',
        'session:s3': 'world',
        bogus: 'x',
      }),
    ).toEqual(['s1', 's3']);
  });

  it('protects pending navigation, duplicate open views and nonempty queues by ID alone', () => {
    const opaque = { get text(): never { throw new Error('prompt text was inspected'); } };
    const queueIds = queuedSessionIds({
      'session: waiting ': [opaque],
      'session:': [opaque],
      'session:empty': [],
      'session:invalid': null as unknown as [],
      new: [opaque],
      unrelated: [opaque],
    });
    expect(queueIds).toEqual(['waiting']);
    const keep = {
      pendingSessionId: 'switch',
      runningSessionIds: ['one', 'two'],
      openSessionIds: ['copy', ' copy ', 'two'],
      queuedSessionIds: queueIds,
    };
    expect(pruneKeepIds(keep)).toEqual(['switch', 'one', 'two', 'copy', 'waiting']);
    expect(hiddenEmptySessionIds(['waiting', 'copy', 'switch', 'one', 'two', 'empty'], keep)).toEqual(['empty']);
  });

  it('prune keep ids include every user-held overlay and draft session', () => {
    const ids = pruneKeepIds({
      activeSessionId: 'active',
      runningSessionIds: ['run-1', 'run-2'],
      pinnedIds: ['pin'],
      archivedIds: ['arch'],
      hiddenIds: ['hide'],
      unreadIds: ['unread'],
      mutedIds: ['mute'],
      draftSessionIds: ['draft'],
    });
    expect(new Set(ids)).toEqual(
      new Set([
        'active',
        'run-1',
        'run-2',
        'pin',
        'arch',
        'hide',
        'unread',
        'mute',
        'draft',
      ]),
    );
  });
});
