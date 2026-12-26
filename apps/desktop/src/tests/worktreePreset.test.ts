import { describe, expect, it } from 'vitest';
import type { WorktreeList } from '../contract';
import { matchesWorktreePreset, worktreePreset } from '../lib/worktreePreset';

const root = 'C:/My project';
const here = 'C:/チェック/alpha';
const branch = 'release/初版';
const current = {
  name: 'alpha', path: here, branch: 'alpha', head: 'a'.repeat(40), is_main: false, is_current: true,
  locked: false, detached: false, prunable: false,
};
const base = {
  ...current, name: 'My project', path: root, branch, head: 'b'.repeat(40), is_current: false, is_main: true,
};
const list: WorktreeList = {
  repo_root: root, repo_name: 'My project', worktrees_dir: 'C:/チェック', branches: ['alpha', branch],
  worktrees: [base, current], review_id: 'old receipt',
  creation: {
    id: '11111111-1111-4111-8111-111111111111', head: current.head, startup: 'one',
    branches: [['alpha', current.head], [branch, base.head]],
  },
};
const source = { repo_root: root, path: here, project_id: '1-2', checkout_id: '1-3' };
const settings = { startup: 'one', config_path: root + '/opencode.toml' };
const build = (inventory = list, selected = branch) =>
  worktreePreset(7, here, source, 'ticket', selected, inventory, settings);

describe('new chat worktree choice', () => {
  it('accepts fresh inventory without retaining its ticket or inheriting copy consent', () => {
    const choice = build()!;
    expect(choice).toMatchObject({ name: 'ticket', base: branch, owner: 7, stage: 'kept' });
    expect(choice).not.toHaveProperty('offerDraft');
    expect(JSON.stringify(choice)).not.toContain('old receipt');
    expect(matchesWorktreePreset(choice, here, source, { ...list, review_id: 'new receipt' }, settings)).toBe(true);
  });

  it('rejects changed tips, ambiguous branches and re-created directories', () => {
    const choice = build()!;
    const changed = { ...base, head: 'e'.repeat(40) };
    const duplicate = { ...base, is_main: false, path: 'C:/チェック/duplicate' };
    for (const update of [
      { worktrees: [changed, current] }, { worktrees: [base, duplicate, current] },
      { worktrees: [base, { ...current, locked: true }] }, { branches: [...list.branches, branch] },
      { worktrees_dir: 'C:/other' }, { review_id: undefined },
    ]) expect(matchesWorktreePreset(choice, here, source, { ...list, ...update }, settings)).toBe(false);
    expect(matchesWorktreePreset(choice, here, { ...source, checkout_id: '1-9' }, list, settings)).toBe(false);
    expect(matchesWorktreePreset(choice, here, { ...source, project_id: '9-1' }, list, settings)).toBe(false);
    expect(matchesWorktreePreset(choice, here, source, list, { ...settings, startup: '' })).toBe(false);
  });

  it('compares tips even when the named branch has no checkout and never retains creation authority', () => {
    const inventory = { ...list, worktrees: [{ ...base, branch: 'primary' }, current] };
    const choice = build(inventory)!;
    expect(choice.baseHead).toBe(base.head);
    expect(JSON.stringify(choice)).not.toContain(list.creation!.id);
    const fresh = { ...list.creation!, id: '22222222-1111-4111-8111-111111111111' };
    expect(matchesWorktreePreset(choice, here, source, { ...inventory, creation: fresh }, settings)).toBe(true);
    expect(matchesWorktreePreset(choice, here, source, {
      ...inventory, creation: { ...fresh, branches: [['alpha', current.head], [branch, 'c'.repeat(40)]] },
    }, settings)).toBe(false);
  });

  it('rejects case aliases, missing settings and ambiguous display names', () => {
    expect(build({ ...list, branches: [...list.branches, 'TruongCode/Ticket'] })).toBeUndefined();
    expect(build({ ...list, worktrees: [...list.worktrees, {
      ...current, path: 'C:/チェック/TICKET', is_current: false, branch: null,
    }] })).toBeUndefined();
    expect(worktreePreset(7, here, source, 'ticket', branch, list, null)).toBeUndefined();
    for (const invalid of ['branch\u202enew', '-option', 'HEAD', 'with space', 'name\n', ' x', 'x'.repeat(256)]) {
      expect(build({ ...list, branches: [...list.branches, invalid] }, invalid)).toBeUndefined();
    }
  });
});
