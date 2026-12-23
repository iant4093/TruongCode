import { describe, expect, it } from 'vitest';
import type { ReviewFile, SessionReview } from '../contract';
import {
  recallReviewFile, rememberReviewFile, retireReviewChoices, type ReviewFileMemory, type ReviewOwner,
} from '../lib/reviewFileMemory';

const owner = {
  sessionId: '11111111-1111-4111-8111-111111111111', workspace: '/Users/jane/repo', createdAt: 123,
};
const view = { owner, source: 'session' as const, base: null, whitespace: false };
const file: ReviewFile = {
  status: 'renamed', path: 'src/Café.ts', old_path: 'old.ts', additions: 1, deletions: 2,
  binary: false, truncated: false, diff: 'content never retained',
};
const result: SessionReview = {
  session_id: owner.sessionId, review_ticket: 'approval only', files: [file],
  totals: { files: 1, additions: 1, deletions: 2, truncated: false }, baseline: null,
};

describe('review file memory', () => {
  it.each(['/Users/jane/repo', 'C:/Apps/Repo', '//host/share/repo'])(
    'resolves a choice only in the returned list under %s with no ticket or text retained',
    workspace => {
      const memory: ReviewFileMemory = new Map();
      const here = { ...view, owner: { ...owner, workspace } };
      rememberReviewFile(memory, here, result, file.path);
      expect(memory.size).toBe(1);
      expect(JSON.stringify([...memory])).not.toContain(file.diff);
      expect(JSON.stringify([...memory])).not.toContain(result.review_ticket);
      expect(recallReviewFile(memory, here, { ...result, files: [{ ...file, diff: 'changed' }] })).toBe(file.path);
      expect(recallReviewFile(new Map(), here, result)).toBeNull();
    },
  );

  it.each([
    [], [file, file], [{ ...file, old_path: 'different.ts' }], [{ ...file, old_path: null }],
    [{ ...file, path: 'src/café.ts' }], [{ ...file, path: file.path.normalize('NFD') }],
    [{ ...file, status: 'deleted' as const }],
    [file, { ...file, path: file.path.toUpperCase() }],
    [file, { ...file, path: file.path.normalize('NFD') }],
  ].map(files => ({ files })))('retires a changed, ambiguous or removed row (#$#)', ({ files }) => {
    const memory: ReviewFileMemory = new Map();
    rememberReviewFile(memory, view, result, file.path);
    expect(recallReviewFile(memory, view, { ...result, files })).toBeNull();
    expect(recallReviewFile(memory, view, result)).toBeNull();
  });

  it('rejects unknown or malformed owners, paths and stale result scopes', () => {
    const memory: ReviewFileMemory = new Map();
    for (const update of [
      { sessionId: null }, { sessionId: '' }, { sessionId: 'bad' },
      { sessionId: '00000000-0000-0000-0000-000000000000' },
      { createdAt: undefined }, { createdAt: -1 }, { createdAt: Number.NaN },
      { workspace: 'relative' }, { workspace: '/work/../other' }, { workspace: '/' + 'a'.repeat(32768) },
    ] satisfies Partial<ReviewOwner>[]) {
      const changed = { ...owner, ...update };
      rememberReviewFile(memory, { ...view, owner: changed },
        { ...result, session_id: changed.sessionId ?? '' }, file.path);
    }
    for (const path of ['../other', '/etc/hosts', 'C:/outside.ts', 'x'.repeat(4097), 'a\u0000b']) {
      rememberReviewFile(memory, view, { ...result, files: [{ ...file, path }] }, path);
      rememberReviewFile(memory, view, { ...result, files: [{ ...file, old_path: path }] }, file.path);
    }
    for (const changed of [
      { ...result, session_id: '22222222-2222-4222-8222-222222222222' },
      { ...result, source: 'branch' as const }, { ...result, ignore_whitespace: true },
      { ...result, base: 'main' }, { ...result, files: [file, file] },
    ]) rememberReviewFile(memory, view, changed, file.path);
    expect(memory.size).toBe(0);
  });

  it('drops a previous owner when moved, recreated or no longer verified even if returning later', () => {
    for (const next of [{ ...owner, workspace: '/other' }, { ...owner, createdAt: 124 }, { ...owner, createdAt: null }]) {
      const memory: ReviewFileMemory = new Map();
      rememberReviewFile(memory, view, result, file.path);
      expect(recallReviewFile(memory, { ...view, owner: next }, result)).toBeNull();
      retireReviewChoices(memory, next);
      expect(recallReviewFile(memory, view, result)).toBeNull();
    }
  });

  it('bounds distinct comparisons, promotes revisited paths and retires a changed working branch', () => {
    const memory: ReviewFileMemory = new Map();
    const comparison = (base: string) => ({ ...view, source: 'branch' as const, base });
    const branch = (base: string): SessionReview =>
      ({ ...result, source: 'branch', base, current_branch: 'feature', is_git: true });
    for (let i = 1; i <= 24; i++) {
      const name = 'base-' + i;
      rememberReviewFile(memory, comparison(name), branch(name), file.path);
    }
    expect(memory.size).toBe(24);
    const read = (name: string) => recallReviewFile(memory, comparison(name), branch(name));
    expect(read('base-1')).toBe(file.path);
    rememberReviewFile(memory, comparison('main'), branch('main'), file.path);
    expect(memory.size).toBe(24);
    expect(read('base-1')).toBe(file.path);
    expect(read('base-2')).toBeNull();
    expect(recallReviewFile(memory, comparison('main'), { ...branch('main'), current_branch: 'another' })).toBeNull();
    expect(read('main')).toBeNull();
  });
});
