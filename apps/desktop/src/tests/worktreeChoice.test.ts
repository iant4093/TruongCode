import { describe, expect, it, vi } from 'vitest';
import type { DraftCheckout, WorktreeList } from '../contract';
import {
  CHECKOUT_CHOICES_KEY, changedDraftCheckout, checkoutChoices, checkoutRoot, recallCheckout, saveCheckoutChoice,
} from '../lib/worktreeChoice';

const receipt = (repo_root: string, path = repo_root): DraftCheckout => ({
  repo_root, path, project_id: '1-2', checkout_id: path === repo_root ? '1-2' : '3-4',
});

function inventory(root: string, linked: string, current = root): WorktreeList {
  return {
    repo_root: root, repo_name: 'repo', worktrees_dir: '/worktrees', branches: [],
    worktrees: [root, linked].map((path) => ({
      path, name: path.split('/').at(-1)!, branch: null, detached: true, head: null,
      is_current: current === path, is_main: root === path, locked: false, prunable: false,
    })),
  };
}

const root = '/repo';
const target = '/checkout';
const other = '/second-project';
const current = receipt(root);
const saved = receipt(root, target);

describe('per-project new chat checkout selection', () => {
  it.each([
    ['/Users/me/Project', '/Users/me/linked tree'],
    ['C:/Projects/One', 'D:/Worktrees/feature'],
    ['//server/share/Project', '//server/share/checkout'],
  ])('checks the exact main and linked checkout in %s, even without a branch or a commit', (main, linked) => {
    const source = receipt(main);
    const destination = receipt(main, linked);
    expect(recallCheckout(inventory(main, linked), main, source, destination)).toBe(true);
    expect(recallCheckout(inventory(main, linked, linked), linked, destination, source)).toBe(true);
    expect(recallCheckout(inventory(main, linked), main, source, source)).toBe(false);
    expect(checkoutRoot(inventory(main, linked), main + '/subdir')).toBeUndefined();
    expect(checkoutRoot(inventory(main, linked), main.toLowerCase())).toBeUndefined();
  });

  it('only offers changed destinations from the main checkout and never narrows a linked project', () => {
    const rows = inventory(root, target);
    const fresh = { repo_root: root, project_id: current.project_id, create: true as const };
    expect(changedDraftCheckout(rows, root, [], [fresh])).toEqual(fresh);
    expect(changedDraftCheckout(rows, root, [fresh], [saved])).toEqual(saved);
    expect(changedDraftCheckout(rows, root, [fresh], [current])).toBeUndefined();
    expect(changedDraftCheckout(rows, root, [current], [saved])).toBeUndefined();
    expect(changedDraftCheckout(rows, root, [current], [{ ...fresh, project_id: '8-8' }])).toBeUndefined();
    expect(changedDraftCheckout(rows, root, [fresh], [])).toBeUndefined();
    expect(changedDraftCheckout(rows, root, [], [receipt(other)])).toBeUndefined();
    expect(changedDraftCheckout(inventory(root, target, target), target, [], [fresh])).toBeUndefined();
    expect(changedDraftCheckout(rows, root + '/subdir', [], [fresh])).toBeUndefined();
    rows.worktrees[1]!.prunable = true;
    expect(changedDraftCheckout(rows, root, [], [saved])).toBeUndefined();
  });

  it('rejects stale inventories, removed, renamed and replaced checkouts and other repositories', () => {
    const check = (list: WorktreeList, choice = saved) => recallCheckout(list, root, current, choice);
    const list = inventory(root, target);
    expect(check(inventory(root, '/renamed'))).toBe(false);
    expect(check(inventory(root, target, target))).toBe(false);
    expect(check(list, { ...saved, repo_root: other })).toBe(false);
    expect(check(list, { ...saved, project_id: '91-7' })).toBe(false);
    list.worktrees[1]!.prunable = true;
    expect(check(list)).toBe(false);
    list.worktrees.pop();
    expect(check(list)).toBe(false);
    list.worktrees.push({ ...list.worktrees[0]! });
    expect(checkoutRoot(list, root)).toBeUndefined();
  });

  it('keeps the create choice path-free, prevents stale overwrite and rejects mixed record shapes', () => {
    let raw: string | null = null;
    const storage = { getItem: () => raw, setItem: (_: string, value: string) => { raw = value; } };
    const fresh = { repo_root: root, project_id: saved.project_id, create: true } as const;
    expect(saveCheckoutChoice(root, undefined, fresh, storage)).toEqual([fresh]);
    expect(checkoutChoices(storage)).toEqual([fresh]);
    expect(saveCheckoutChoice(root, current, saved, storage)).toBeNull();
    expect(saveCheckoutChoice(root, fresh, { ...fresh, project_id: '2-7' }, storage)).toBeNull();
    expect(saveCheckoutChoice(root, fresh, saved, storage)).toEqual([saved]);
    expect(saveCheckoutChoice(root, saved, fresh, storage)).toEqual([fresh]);
    for (const mixed of [{ ...saved, create: true }, { ...fresh, create: false }, { ...fresh, path: root },
      { ...fresh, checkout_id: '1-4' }, { ...fresh, repo_root: '../other' }]) {
      raw = JSON.stringify([mixed]);
      expect(checkoutChoices(storage)).toEqual([]);
      expect(saveCheckoutChoice(root, undefined, current, storage)).toBeNull();
    }
  });

  it('merges unrelated choices and rejects another window winning the same choice', () => {
    let raw: string | null = null;
    const storage = { getItem: () => raw, setItem: vi.fn((key: string, value: string) => {
      expect(key).toBe(CHECKOUT_CHOICES_KEY);
      raw = value;
    }) };
    const second = receipt(other);
    expect(checkoutChoices(storage)).toEqual([]);
    expect(saveCheckoutChoice(root, undefined, current, storage)).toEqual([current]);
    expect(saveCheckoutChoice(other, undefined, second, storage)).toEqual([current, second]);
    expect(saveCheckoutChoice(root, current, saved, storage)).toEqual([second, saved]);
    expect(saveCheckoutChoice(root, current, undefined, storage)).toBeNull();
    expect(saveCheckoutChoice(root, saved, { ...saved, project_id: '53-4' }, storage)).toBeNull();
    expect(checkoutChoices(storage)).toEqual([second, saved]);
    expect(saveCheckoutChoice(root, saved, undefined, storage)).toEqual([second]);
    expect(checkoutChoices(storage)).toEqual([second]);
    expect(storage.setItem).toHaveBeenCalledTimes(4);
  });

  it('fails closed on malformed, duplicate, unavailable and changing storage', () => {
    const text = JSON.stringify([saved]);
    const storage = { getItem: vi.fn(() => text), setItem: vi.fn() };
    for (const value of ['{', '{}', JSON.stringify([saved, saved]),
      JSON.stringify([{ ...saved, path: '/repo/../linked' }]), JSON.stringify([{ ...saved, path: 'relative' }]),
      JSON.stringify([{ ...saved, path: '/repo/\u0000' }]), JSON.stringify([{ ...saved, checkout_id: '' }]),
    ]) {
      storage.getItem.mockReturnValueOnce(value).mockReturnValueOnce(value);
      expect(checkoutChoices(storage)).toEqual([]);
      expect(saveCheckoutChoice(root, undefined, current, storage)).toBeNull();
    }
    storage.getItem.mockReturnValueOnce(text).mockReturnValueOnce('[]');
    expect(saveCheckoutChoice(root, saved, current, storage)).toBeNull();
    expect(storage.setItem).not.toHaveBeenCalled();
    storage.setItem.mockImplementation(() => { throw new Error('quota'); });
    expect(saveCheckoutChoice(root, saved, current, storage)).toBeNull();
    expect(checkoutChoices(null)).toEqual([]);
    expect(saveCheckoutChoice(root, undefined, current, null)).toBeNull();
  });
});
