import { expect, it } from 'vitest';
import { canOpenFork, forgetFork, forkLinks } from '../lib/forkOrigin';
import { stateFromSnapshot } from '../lib/workbench';
import { session, snapshot, SESSION_ID_2 } from './fixtures';

const source = session({ title: ' ' });
const branch = session({ id: SESSION_ID_2, title: 'Version B', fork_origin: {
  session_id: source.id, boundary: { type: 'before', message_id: 'first' }, copied_messages: 0,
} });
const fork = session({ id: 'child', fork_origin: {
  session_id: branch.id, boundary: { type: 'through', message_id: 'old' }, copied_messages: 5,
} });
const board = stateFromSnapshot(snapshot({
  session: branch, sessions: [source, branch, fork, session({ id: 'grandchild', fork_origin: {
    session_id: fork.id, boundary: { type: 'empty' }, copied_messages: 0,
  } })],
}));

it('uses direct local relationships and the original message count even when both chats are now empty', () => {
  expect(forkLinks(board)).toMatchObject({
    source: { id: source.id, title: 'Untitled', summary: '0 messages copied before the selected prompt' },
    copies: [{ id: fork.id, summary: 'Copied through message 5' }],
  });
  const opened = forkLinks({ ...board, activeSession: fork, activeSessionId: fork.id });
  expect(opened?.copies[0]?.summary).toBe('0 messages copied from an empty chat');
  expect(opened?.source?.id).toBe(branch.id);
});

it('never treats a worker, missing endpoint, self-reference or pending deletion as a navigation target', () => {
  expect(forkLinks(board, [source.id, fork.id])).toBeNull();
  expect(forkLinks(board, [branch.id])).toBeNull();
  expect(forkLinks({ ...board, sessions: [] })).toBeNull();
  expect(forkLinks({ ...board, activeSession: { ...branch, parent_id: source.id } })).toBeNull();
  expect(forkLinks({ ...board, sessions: [{ ...branch, parent_id: source.id }, fork] })).toBeNull();
  expect(forkLinks({ ...board, sessions: [source, fork].map((row) => ({ ...row, parent_id: 'agent' })) })).toBeNull();
  expect(forkLinks({ ...board, sessions: [branch], activeSession: {
    ...branch, fork_origin: { ...branch.fork_origin!, session_id: branch.id },
  } })).toBeNull();
});

it('refuses malformed copy metadata and stale selections even if the destination id is still present', () => {
  const origin = branch.fork_origin!;
  for (const invalid of [
    { ...origin, copied_messages: -1 },
    { ...origin, copied_messages: 1.2 },
    { ...origin, boundary: { type: 'through' as const, message_id: 'x' } },
    { ...origin, boundary: { type: 'before' as const, message_id: '' } },
    { ...origin, boundary: { type: 'empty' as const }, copied_messages: 4 },
  ]) expect(forkLinks({ ...board, activeSession: { ...branch, fork_origin: invalid } })?.source).toBeNull();
  const current = forkLinks(board)!;
  expect(canOpenFork(current, current, fork.id)).toBe(true);
  expect(canOpenFork(current, current, source.id)).toBe(true);
  expect(canOpenFork(current, current, 'grandchild')).toBe(false);
  expect(canOpenFork(current, { ...current, fromSessionId: fork.id }, source.id)).toBe(false);
  expect(canOpenFork(current, { ...current, workspace: '/stale' }, source.id)).toBe(false);
  expect(canOpenFork(null, current, source.id)).toBe(false);
});

it('retires a moved or deleted edge only in the original workspace without deleting sessions', () => {
  const scope = forkLinks(board)!;
  expect(forgetFork(board, { ...scope, workspace: '/elsewhere' }, source.id)).toBe(board);
  const noCopy = forgetFork(board, scope, fork.id);
  expect(forkLinks(noCopy)).toMatchObject({ source: scope.source, copies: [] });
  expect(noCopy.sessions.map((s) => s.id)).toEqual(board.sessions.map((s) => s.id));
  const noSource = forgetFork(board, scope, source.id);
  expect(forkLinks(noSource)).toMatchObject({ source: null, copies: scope.copies });
  expect(noSource.sessions.find((row) => row.id === branch.id)?.fork_origin).toBeNull();
});
