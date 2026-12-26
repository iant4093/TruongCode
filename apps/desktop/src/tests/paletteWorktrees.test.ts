import { describe, expect, it, vi } from 'vitest';
import type { WorktreeList } from '../contract';
import { matchingWorktrees, paletteWorktrees } from '../lib/paletteWorktrees';

const main = '/dev/app';
const work = '/dev/linked/app';
function listed(): WorktreeList {
  return { review_id: 'aaaaaaaa-1111-4111-8111-111111111111',
    repo_root: main, repo_name: 'app', worktrees_dir: '/data/trees', branches: [],
    worktrees: [main, work, '/dev/plans/app'].map((path, i) => ({
      name: 'app', path, branch: i === 2 ? null : i === 1 ? '变化/one' : 'main', detached: i === 2,
      head: (i + 1).toString().repeat(40), locked: !i, is_current: i === 1, is_main: !i, prunable: false,
    })) };
}

describe('reviewing worktrees in the project palette', () => {
  it('uses the active subfolder, preserves the main checkout and disambiguates duplicate names', async () => {
    const rows = listed();
    const load = vi.fn(async () => rows);
    const result = await paletteWorktrees(work + '/src', load);
    expect(load).toHaveBeenCalledTimes(1);
    if (!('data' in result)) throw Error('No checkout list');
    const { data } = result;
    expect(data.current.path).toBe(work);
    expect(data.main.path).toBe(main);
    expect(matchingWorktrees(data.rows, '变化 ONE app')).toEqual([rows.worktrees[1]]);
    expect(matchingWorktrees(data.rows, 'detached 3333')).toEqual([rows.worktrees[2]]);
    expect(matchingWorktrees(data.rows, 'plans app')).toEqual([rows.worktrees[2]]);
    rows.worktrees.reverse();
    expect(await paletteWorktrees(work, load, { data, row: data.main })).toHaveProperty('data');
    expect(await paletteWorktrees(work, load, { data, row: data.current })).toHaveProperty('error');
    expect(await paletteWorktrees(work, load, { data, row: { ...data.main } })).toHaveProperty('error');
  });

  it('rejects stale, missing or duplicated owners and unsafe or ambiguous project paths', async () => {
    const rows = listed();
    const load = async () => rows;
    for (const workspace of [main, work + 'leak', '/dev/link', work + '/../app']) {
      expect(await paletteWorktrees(workspace, load)).toHaveProperty('error');
    }
    const invalid: Array<(list: WorktreeList) => void> = [
      l => { l.repo_root = '/elsewhere'; },
      l => { delete l.review_id; },
      l => { l.review_id = 'bad'; },
      l => { l.worktrees.push(l.worktrees[2]); },
      l => { l.worktrees[0].is_main = false; },
      l => { l.worktrees[1].prunable = true; },
      l => { l.worktrees[2].is_current = true; },
      l => { l.worktrees[2].path = '/dev/../app'; },
      l => { l.worktrees[2].path = '/dev/\u202e/app'; },
      l => { l.worktrees[2].branch = 'test\nme'; },
      l => { l.worktrees[2].path = work + '/app'; },
      l => { l.worktrees[2].head = 'HEAD'; },
      l => { l.worktrees = Array(513).fill(l.worktrees[1]); },
    ];
    for (const mutate of invalid) {
      const list = listed();
      mutate(list);
      expect(await paletteWorktrees(work + '/app', async () => list)).toHaveProperty('error');
    }
  });

  it('will not switch on changed checkout facts, including in-place changes to a previous DTO', async () => {
    for (const target of [0, 1, 2]) {
      const list = listed();
      const load = async () => list;
      const result = await paletteWorktrees(work, load);
      if (!('data' in result)) throw Error('Missing preview');
      const { data } = result;
      const row = data.rows[2];
      const entry = list.worktrees[target];
      for (const facts of [
        { locked: !entry.locked }, { branch: 'elsewhere' }, { detached: !entry.detached }, { prunable: true },
        { head: 'b'.repeat(40) }, { path: '/moved/app' },
      ]) {
        list.worktrees[target] = { ...entry, ...facts };
        expect(await paletteWorktrees(work, load, { data, row })).toHaveProperty('error');
      }
    }
  });

  it('does not leak raw repository errors', async () => {
    expect(JSON.stringify(await paletteWorktrees(work, async () => { throw Error('/private/path'); })))
      .not.toContain('/private/path');
    expect(await paletteWorktrees(work, async () => { throw Error('Not a git repository.'); }))
      .toEqual({ error: 'This project is not a Git repository.' });
  });

  it('rejects an identical display with a new native directory identity', async () => {
    const result = await paletteWorktrees(work, async () => listed());
    if (!('data' in result)) throw Error('Missing preview');
    const { data } = result;
    const refresh = async () => ({ ...listed(), review_id: 'bbbbbbbb-1111-4111-8111-111111111111' });
    expect(await paletteWorktrees(work, refresh, { data, row: data.main })).toHaveProperty('error');
  });
});
