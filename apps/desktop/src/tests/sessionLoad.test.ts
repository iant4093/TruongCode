import { describe, expect, it } from 'vitest';
import {
  sessionLoadCurrent, sessionLoadMatches, sessionLoadTarget, workerPathIndex,
} from '../lib/sessionLoad';
import { session, snapshot, userMessage } from './fixtures';

describe('local chat selection', () => {
  const primary = session();
  const child = session({ id: 'child', parent_id: primary.id, created_at: 42 });
  const board = { workspacePath: '/work/demo', sessions: [primary, child] };

  it('binds local rows to the original project, creation and parent, without display fields', () => {
    expect(sessionLoadTarget(board, primary.id)).toEqual({
      workspace: board.workspacePath, created_at: primary.created_at, parent_id: null,
    });
    const target = sessionLoadTarget(board, child.id)!;
    expect(target).toEqual({ workspace: board.workspacePath, created_at: 42, parent_id: primary.id });
    expect(sessionLoadCurrent({ ...board, workspacePath: '/elsewhere' }, child.id, target)).toBe(false);
    expect(sessionLoadCurrent({ ...board, sessions: [primary] }, child.id, target)).toBe(false);
    for (const changed of [{ created_at: 43 }, { parent_id: null }, { parent_id: 'sibling' }]) {
      const replacement = { ...child, ...changed };
      expect(sessionLoadCurrent({ ...board, sessions: [replacement] }, child.id, target)).toBe(false);
      expect(sessionLoadTarget({ ...board, sessions: [child, replacement] }, child.id)).toBeUndefined();
    }
  });

  it('rejects unlisted or unverified local destinations', () => {
    expect(sessionLoadTarget(board, 'missing')).toBeUndefined();
    expect(sessionLoadTarget({ ...board, workspacePath: ' ' }, child.id)).toBeUndefined();
    for (const changed of [{ id: '' }, { created_at: NaN }, { created_at: 2 ** 53 }, { parent_id: '' }]) {
      const invalid = { ...child, ...changed };
      expect(sessionLoadTarget({ ...board, sessions: [invalid] }, invalid.id)).toBeUndefined();
    }
  });

  it('accepts renamed or appended replies only for the exact requested chat and messages', () => {
    const target = sessionLoadTarget(board, child.id)!;
    const renamed = { ...child, title: 'Renamed', updated_at: child.updated_at + 1 };
    const message = userMessage('m', 'New entry', 43, child.id);
    const detail = { ...snapshot(), session: renamed, messages: [message] };
    expect(sessionLoadCurrent({ ...board, sessions: [renamed] }, child.id, target)).toBe(true);
    expect(sessionLoadMatches(detail, child.id, target)).toBe(true);
    for (const changed of [{ id: 'other' }, { created_at: 43 }, { parent_id: null }]) {
      expect(sessionLoadMatches({ ...detail, session: { ...child, ...changed } }, child.id, target)).toBe(false);
    }
    expect(sessionLoadMatches({ ...detail, messages: [message, userMessage('m2', 'Other')] }, child.id, target))
      .toBe(false);
  });

  it('requires complete, unambiguous worker paths and accepts 128 nodes including the root', () => {
    const chain = Array.from({ length: 129 }, (_, i) => ({
      id: String(i), created_at: i + 1, parent_id: i ? String(i - 1) : null,
    }));
    const path = workerPathIndex(chain);
    expect(path('127', '0')).toEqual(chain.slice(0, 128).reverse());
    expect(path('128', '0')).toBeUndefined();
    expect(path('3', '1')).toBeUndefined();
    expect(workerPathIndex(chain.slice(1))('2', '0')).toBeUndefined();
    expect(workerPathIndex([{ ...chain[0], parent_id: '1' }, chain[1]])('1', '0')).toBeUndefined();
    expect(workerPathIndex([...chain, { ...chain[1], created_at: 4 }])('2', '0')).toBeUndefined();
  });
});
