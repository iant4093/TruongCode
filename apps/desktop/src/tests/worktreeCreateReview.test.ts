import { beforeEach, describe, expect, it, vi } from 'vitest';
import { createWorktree, type WorktreeList } from '../contract';
import { worktreeCreation, WorktreeCreationReviews } from '../lib/worktrees';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
beforeEach(() => invoke.mockReset());

const path = 'C:/Project α';
const settings = { config_path: path + '/opencode.toml', startup: 'echo "資料"\n\techo done' };
const id = 'ca3b5002-1111-4111-8111-111111111111';
const topic = '作業/試験';
function list(length = 40): WorktreeList {
  const head = 'a'.repeat(length);
  const branches = ['main', topic];
  return {
    repo_root: path, repo_name: 'Project α', worktrees_dir: 'C:/worktrees', branches,
    worktrees: [{ name: 'Project α', path, head, is_current: true, is_main: true, prunable: false,
      branch: 'main', locked: false, detached: false }],
    creation: { id, head, branches: [['main', head], [topic, 'b'.repeat(length)]], startup: settings.startup },
  };
}

describe('worktree creation reviews', () => {
  it.each([40, 64])('binds current HEAD and an unoccupied local branch to exact %i digit commits', async length => {
    const inventory = list(length);
    expect(worktreeCreation(inventory, settings, '')).toEqual({ id, commit: 'a'.repeat(length), startup: settings.startup });
    const review = worktreeCreation(inventory, settings, topic)!;
    expect(review).toEqual({ id, commit: 'b'.repeat(length), startup: settings.startup });
    await createWorktree(path, 'test', topic, review.id, review.commit);
    expect(invoke).toHaveBeenCalledWith('create_worktree', {
      expectedWorkspace: path, name: 'test', base: topic, creationId: id, commit: 'b'.repeat(length),
    });
    expect(JSON.stringify(invoke.mock.calls)).not.toContain('echo');
  });

  it('rejects partial, mismatched and ambiguous inventories without a fallback', () => {
    const inventory = list();
    const receipt = inventory.creation!;
    const [main, selected] = receipt.branches;
    const review = (update: Partial<typeof receipt>) =>
      worktreeCreation({ ...inventory, creation: { ...receipt, ...update } }, settings, topic);
    expect(worktreeCreation({ ...inventory, creation: undefined, review_id: id }, settings, '')).toBeUndefined();
    expect(worktreeCreation(inventory, null, '')).toBeUndefined();
    expect(worktreeCreation(inventory, { ...settings, config_path: 'C:/other/opencode.toml' }, topic)).toBeUndefined();
    expect(worktreeCreation(inventory, settings, 'HEAD')).toBeUndefined();
    expect(worktreeCreation(inventory, settings, 'other')).toBeUndefined();
    expect(review({ id: 'id' })).toBeUndefined();
    expect(review({ head: 'c'.repeat(40) })).toBeUndefined();
    expect(review({ branches: [main] })).toBeUndefined();
    expect(review({ branches: [selected, main] })).toBeUndefined();
    expect(review({ branches: [['main', selected[1]], selected] })).toBeUndefined();
    expect(review({ branches: [main, [topic, 'b'.repeat(64)]] })).toBeUndefined();
    expect(review({ startup: settings.startup + ' ' })).toBeUndefined();
    expect(worktreeCreation({ ...inventory, branches: [topic, topic],
      creation: { ...receipt, branches: [selected, selected] } }, settings, topic)).toBeUndefined();
    for (const startup of ['a'.repeat(2001), 'echo \u0000', 'echo \u202Ehidden']) {
      expect(worktreeCreation({ ...inventory, creation: { ...receipt, startup } }, { ...settings, startup }, '')).toBeUndefined();
    }
  });

  it('does not renew or replay a one-use approval on identical relists', () => {
    const reviews = new WorktreeCreationReviews();
    expect(reviews.consume(id, 0)).toBe(false);
    expect(reviews.receive(list(), 0).creation?.id).toBe(id);
    expect(reviews.receive(list(), 899_999).creation?.id).toBe(id);
    expect(reviews.consume(id, 900_000)).toBe(false);
    expect(reviews.receive(list(), 900_001).creation).toBeUndefined();
    const next = list();
    const nextId = '11111111-1111-4111-8111-111111111111';
    next.creation!.id = nextId;
    expect(reviews.receive(next, 900_001).creation?.id).toBe(nextId);
    expect(reviews.consume(nextId, 900_001)).toBe(true);
    expect(reviews.consume(nextId, 900_001)).toBe(false);
    expect(reviews.receive(next, 900_002).creation).toBeUndefined();
  });

  it('never forwards a short, malformed or absent review to the host', async () => {
    for (const commit of ['bad', 'b'.repeat(39), 'B'.repeat(40), 'g'.repeat(64), '0'.repeat(40)]) {
      await expect(createWorktree(path, 'test', null, id, commit)).rejects.toThrow('Review');
    }
    await expect(createWorktree(path, 'test', null, 'none', 'a'.repeat(40))).rejects.toThrow('Review');
    expect(invoke).not.toHaveBeenCalled();
  });
});
