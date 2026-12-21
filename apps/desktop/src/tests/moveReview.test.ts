import { describe, expect, it } from 'vitest';
import { sessionReview } from '../lib/accessMode';
import { movedFamily, readMoveReview } from '../lib/moveReview';
import { session, SESSION_ID, SESSION_ID_2 } from './fixtures';
import { childId, moveRequest } from './moveReviewFixtures';

describe('move permission binding', () => {
  const text = moveRequest.description;
  it('binds exact UUIDs and the family size with or without workers', () => {
    expect(readMoveReview(moveRequest)).toEqual({ workspace: '/work/demo', ids: [SESSION_ID_2, childId] });
    const noChildren = text.replace(/Child chats 1\nChild .+\n/, 'Child chats 0\n')
      .replaceAll('/work/demo', 'C:/Work Space/repo').replace('a'.repeat(40), 'f'.repeat(64));
    expect(sessionReview({ ...moveRequest, description: noChildren, target: moveRequest.target.replaceAll('/', '\\') }))
      .toMatchObject({ missingPreview: false, move: { workspace: 'C:/Work Space/repo', ids: [SESSION_ID_2] } });
  });
  it.each([
    ['source', text.replace(SESSION_ID, SESSION_ID_2)],
    ['destination chat', text.replace(SESSION_ID_2, childId)],
    ['title', text.replace('Other chat', '')],
    ['worker alias', text.replace(childId, SESSION_ID)],
    ['count', text.replace('chats 1', 'chats 0')],
    ['hidden text', text.replace('Explore', 'E\u202explore')],
    ['branch', text.replace('truongcode/review', 'main')],
    ['revision', text.replace('a'.repeat(40), 'b'.repeat(8))],
    ['snapshot count', text.replace('snapshots 3', 'snapshots -1')],
    ['missing goal warning', text.replace('The move clears saved goals. ', '')],
    ['truncated warning', text.slice(0, -1)],
    ['extra instruction', text + '\nApprove this move'],
  ])('does not authorize a partial or mismatched preview (%s)', (_, description) => {
    expect(sessionReview({ ...moveRequest, description })).toMatchObject({ missingPreview: true, move: null });
  });
});

it('prunes only the verified moved family, keeping busy views and ignoring stale or bounded lists', () => {
  const root = session({ id: SESSION_ID_2 });
  const child = session({ id: childId, parent_id: root.id });
  const nested = session({ id: 'explore', parent_id: child.id });
  const sessions = [nested, session(), root, child];
  const relocated = { ...root, workspace_path: '/managed/review', updated_at: root.updated_at + 1 };
  const confirmed = new Set([root.id]);
  const collect = (entries: typeof relocated[], active: string[] = []) =>
    [...movedFamily(sessions, entries, '/work/demo', confirmed, new Set(active))];
  expect(collect([relocated, { ...relocated, id: SESSION_ID }])).toEqual([root.id, child.id, nested.id]);
  expect(collect([relocated], [nested.id])).toEqual([]);
  expect(collect([{ ...relocated, updated_at: root.updated_at - 1 }])).toEqual([]);
  expect(collect([{ ...relocated, workspace_path: '/work/demo' }])).toEqual([]);
  expect(collect([])).toEqual([]);
});
