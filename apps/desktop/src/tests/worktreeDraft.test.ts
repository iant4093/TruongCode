// @vitest-environment jsdom
import { afterEach, describe, expect, it } from 'vitest';
import type { WorktreeCreateResult, WorktreeList } from '../contract';
import { MAX_DRAFT_ENTRIES } from '../lib/drafts';
import { type DraftBook, loadWorkspaceDrafts, saveWorkspaceDrafts } from '../lib/workspaceDrafts';
import { confirmedWorktreeDraft, copyWorktreeDraft, plainWorktreeDraft, prepareWorktreeDraft } from '../lib/worktreeDraft';

const source = 'C:/My project';
const destination = 'C:/チェック/ticket';
const offer = { source, destination, epoch: 3 };
const draft = 'Fix sorting';
const saved = { workspace: source, text: draft };
const book: DraftBook = { entries: [saved] };
const settings = { config_path: source + '/opencode.toml', startup: '' };
const result: WorktreeCreateResult = {
  worktree: {
    is_main: false, is_current: false, path: destination, name: 'ticket',
    detached: false, prunable: false, locked: false, head: 'abcdef', branch: 'truongcode/ticket',
  },
  startup: { status: 'skipped', exit_code: null, duration_ms: 0, output: '', truncated: false },
};
const before: WorktreeList = {
  repo_root: source, repo_name: 'My project', worktrees_dir: 'C:/チェック',
  worktrees: [{ ...result.worktree, is_main: true, is_current: true, path: source, name: 'My project', branch: 'main' }],
  branches: ['main'],
};
const after = { ...before, review_id: 'new receipt', worktrees: [...before.worktrees, result.worktree] };

afterEach(() => localStorage.clear());

describe('worktree draft transfer', () => {
  it.each([
    ' ', '/help', '  !pwd', 'Please run\n!task', 'Use $review', 'See @src/Main.tsx',
    'Look at #thread', 'file:///outside', 'src/lib', 'C:\\project', '[Read this](link)',
    'Read \x60app.ts\x60', 'Authorization: value', '[hidden]', 'api key', 'abc\u0000data',
    'control\u202ehidden', 'look\u200bhere', 'a'.repeat(16_385),
  ])('rejects contextual or unsafe text case $#', text => {
    expect(plainWorktreeDraft({ entries: [{ workspace: source, text }] }, source, text)).toBe(false);
  });

  it('binds exact text and denies queues, quarantine and wrong workspace', () => {
    expect(plainWorktreeDraft(book, source, draft)).toBe(true);
    expect(plainWorktreeDraft(book, source, draft + ' ')).toBe(false);
    expect(plainWorktreeDraft(book, source.toLowerCase(), draft)).toBe(false);
    expect(plainWorktreeDraft({ ...book, unassigned: { text: draft } }, source, draft)).toBe(false);
    expect(plainWorktreeDraft({ entries: [{ ...saved, queue: [{ id: 'id', createdAt: 1, text: draft }] }] },
      source, draft)).toBe(false);
  });

  it('keeps a body-free request scoped to a missing path in the verified source checkout', () => {
    expect(prepareWorktreeDraft(book, source, before, 'ticket', 3)).toEqual(offer);
    expect(prepareWorktreeDraft(book, source + '/subfolder', before, 'ticket', 3)).toBeUndefined();
    expect(prepareWorktreeDraft(book, source, after, 'ticket', 3)).toBeUndefined();
    expect(prepareWorktreeDraft(book, source, before, '../ticket', 3)).toBeUndefined();
    expect(prepareWorktreeDraft({ entries: [saved, { workspace: destination, text: 'Other' }] },
      source, before, 'ticket', 3)).toBeUndefined();
  });

  it('requires the post-create receipt, same eligible branch, path, commit, base and script', () => {
    const ready = (list: WorktreeList, created = result) =>
      confirmedWorktreeDraft(offer, before, settings, 'main', created, list, settings);
    expect(ready(after)).toBe(true);
    expect(ready({ ...after, review_id: undefined })).toBe(false);
    expect(ready({ ...after, branches: [] })).toBe(false);
    expect(ready({ ...after, worktrees_dir: 'C:/unexpected' })).toBe(false);
    expect(ready({ ...after, worktrees: [...after.worktrees, result.worktree] })).toBe(false);
    for (const change of [{ path: 'C:/other' }, { name: 'other' }, { head: 'different' },
      { branch: 'other' }, { prunable: true }, { detached: true }, { locked: true }]) {
      const changed = { ...result.worktree, ...change };
      expect(ready({ ...after, worktrees: [...before.worktrees, changed] })).toBe(false);
      expect(ready(after, { ...result, worktree: changed })).toBe(false);
    }
    expect(ready(after, { ...result, startup: { ...result.startup, status: 'ok', exit_code: 0 } })).toBe(false);
  });

  it('never drops the oldest draft to make room for a copy', () => {
    const full = { entries: Array.from({ length: MAX_DRAFT_ENTRIES }, (_, i) =>
      i === 1 ? saved : { ...saved, workspace: source + i }) };
    expect(saveWorkspaceDrafts(full)).toBe(true);
    expect(copyWorktreeDraft(full, offer)).toBeUndefined();
    expect(loadWorkspaceDrafts()).toEqual(full);
  });
});
