import { expect, it } from 'vitest';
import type { SessionRewindPreview } from '../contract';
import { ownsRewind, rewindPreview, rewindSnapshotMatches, rewindTarget } from '../lib/rewind';
import { stateFromSnapshot } from '../lib/workbench';
import { SESSION_ID_2, assistantMessage, session, snapshot, textPart, userMessage } from './fixtures';

const workspace = 'C:/Work';
const messageId = 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa';
const assistantId = 'bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb';
const raw = snapshot({ workspace_path: workspace, messages: [
  userMessage(messageId, 'Question'), assistantMessage(assistantId, [textPart('Answer')]),
] });
const board = stateFromSnapshot(raw);
const state = { board, composerOwner: 1, composerRevision: 2, preferences: { activeTabId: 'tab' } };
const ticket = 'aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee';
const preview: SessionRewindPreview = {
  ticket, removed_messages: 2, files: [{ path: 'src/intro 1.PDF', action: 'restore' }],
};

it('binds a saved visible user or assistant anchor to one primary session, transcript, tab and draft', () => {
  const target = rewindTarget(state, messageId)!;
  expect(target.sessionId).toBe(raw.session?.id);
  expect(ownsRewind(state, target)).toBe(true);
  expect(rewindTarget(state, assistantId)?.messageId).toBe(assistantId);
  expect(rewindTarget(state, 'never displayed')).toBeNull();
  for (const previous of [
    { ...state, preferences: { activeTabId: 'other' } }, { ...state, composerRevision: 3 },
    { ...state, composerOwner: 2 }, { ...state, board: { ...board, workspacePath: 'c:/Work' } },
    { ...state, board: { ...board, activeSession: session({ created_at: 0 }) } },
    { ...state, board: { ...board, turns: board.turns.slice() } },
  ]) expect(ownsRewind(previous, target)).toBe(false);
  for (const change of [
    { workspacePath: '../project' }, { activeSession: session({ parent_id: SESSION_ID_2 }) },
    { activeSessionId: SESSION_ID_2 }, { turns: [...board.turns, ...board.turns] },
    { turns: board.turns.map(row => ({ ...row, steerPending: true })) },
  ]) expect(rewindTarget({ ...state, board: { ...board, ...change } }, messageId)).toBeNull();
  expect(rewindSnapshotMatches(raw, target)).toBe(false);
  expect(rewindSnapshotMatches({ ...raw, messages: [] }, target)).toBe(true);
  expect(rewindSnapshotMatches({ ...raw, messages: [userMessage('old', 'foreign', 0, SESSION_ID_2)] }, target)).toBe(false);
});

it('never presents a partial, duplicate or unsafe destructive preview', () => {
  const parse = (input: unknown) => rewindPreview(input as SessionRewindPreview, workspace);
  for (const value of [null, {}, { ...preview, ticket: '' }, { ...preview, ticket: ticket.replace(/[a-f0-9]/g, '0') },
    ...[0, -1, 2.5, '2', null, true, Number.MAX_SAFE_INTEGER + 1].map(removed_messages => ({ ...preview, removed_messages })),
    { ...preview, files: undefined }, { ...preview, files: 10 },
  ]) expect(parse(value)).toBeNull();
  for (const item of [null, ...['../doc', '.env', '.git/config', '/p', 'a\u202e.svg', 'SRC/Intro 1.pdf', 'src/intro 1.PDF']
    .map(path => ({ path, action: 'remove' })), { path: 'okay.txt', action: 'other' }, { path: 2, action: 'restore' },
  ]) expect(parse({ ...preview, files: [...preview.files, item] })).toBeNull();
  const extra = { ...preview, private: '/private', files: [{ ...preview.files[0], private: '/private' }] };
  const copy = parse(extra);
  expect(copy).toEqual(preview);
  extra.files[0]!.path = '/private';
  expect(copy).toEqual(preview);
});

it('enforces all 512 paths and the combined 64 KiB UTF-8 byte limit without splitting or dropping files', () => {
  const files = Array.from({ length: 512 }, (_, n) => ({
    action: 'absent' as const, path: String(n).padStart(3, '0') + 'π'.repeat(62) + 'a',
  }));
  const parse = (input: typeof files) => rewindPreview({ ...preview, files: input }, workspace);
  expect(parse(files)?.files).toEqual(files);
  expect(parse([...files, { path: 'extra', action: 'absent' }])).toBeNull();
  expect(parse(files.map((item, i) => i ? item : { ...item, path: item.path + 'x' }))).toBeNull();
  expect(parse([])).toEqual({ ...preview, files: [] });
});

it('distinguishes a messages-only receipt from an ordinary review without file changes', () => {
  const ordinary = { ...preview, files: [] };
  const messages = { ...ordinary, keeps_files: true as const };
  expect(rewindPreview(ordinary, '/project')).toEqual(ordinary);
  expect(rewindPreview(ordinary, '/project', true)).toBeNull();
  expect(rewindPreview(messages, '/project')).toBeNull();
  expect(rewindPreview(messages, '/project', true)).toEqual(messages);
  expect(rewindPreview({ ...preview, keeps_files: true }, '/project', true)).toBeNull();
  for (const value of [null, 'true', 1, false]) {
    const wrong = { ...ordinary, keeps_files: value } as unknown as SessionRewindPreview;
    expect(rewindPreview(wrong, '/project')).toBeNull();
    expect(rewindPreview(wrong, '/project', true)).toBeNull();
  }
});
