// Pure model for the T30 session-wide Review pane: grouping, status marks,
// summary labels, keyboard selection and the OpenCode review shortcut.
import { describe, expect, it } from 'vitest';
import type { ReviewFile, ReviewTotals, SessionReview } from '../contract';
import {
  REVIEW_GROUP_LABELS,
  REVIEW_GROUP_ORDER,
  REVIEW_STATUS_LETTERS,
  describeReviewError,
  edgeReviewPath,
  firstReviewPath,
  flattenReviewFiles,
  groupReviewFiles,
  hasReviewChanges,
  isReviewShortcut,
  nextReviewPath,
  reviewStatusLabel,
  reviewSummary,
} from '../lib/review';

function file(overrides: Partial<ReviewFile> & { path: string }): ReviewFile {
  return {
    status: 'modified',
    additions: 1,
    deletions: 0,
    diff: '',
    binary: false,
    truncated: false,
    ...overrides,
  };
}

const FILES: ReviewFile[] = [
  file({ path: 'src/app.tsx', status: 'modified', additions: 12, deletions: 4 }),
  file({ path: 'src/new.ts', status: 'added', additions: 30, deletions: 0 }),
  file({ path: 'old.txt', status: 'deleted', additions: 0, deletions: 7 }),
  file({ path: 'README.md', status: 'modified', additions: 2, deletions: 1 }),
];

const TOTALS: ReviewTotals = { files: 4, additions: 44, deletions: 12, truncated: false };

function review(overrides: Partial<SessionReview> = {}): SessionReview {
  return {
    session_id: '11111111-1111-4111-8111-000000000001',
    baseline: { snapshot_id: '22222222-2222-4222-8222-000000000002', created_at: 1, snapshots: 2 },
    files: FILES,
    totals: TOTALS,
    ...overrides,
  };
}

describe('review grouping and labels', () => {
  it('groups in fixed Modified → Added → Deleted order and drops empty groups', () => {
    const groups = groupReviewFiles(FILES);
    expect(groups.map((group) => group.status)).toEqual(['modified', 'added', 'deleted']);
    expect(groups.map((group) => group.label)).toEqual(['Modified', 'Added', 'Deleted']);
    expect(groups[0]?.files.map((f) => f.path)).toEqual(['src/app.tsx', 'README.md']);
    expect(groups[1]?.files.map((f) => f.path)).toEqual(['src/new.ts']);
    expect(groups[2]?.files.map((f) => f.path)).toEqual(['old.txt']);

    const onlyDeleted = groupReviewFiles([file({ path: 'gone.txt', status: 'deleted' })]);
    expect(onlyDeleted.map((group) => group.label)).toEqual(['Deleted']);
    expect(groupReviewFiles([])).toEqual([]);
    expect(REVIEW_GROUP_ORDER).toEqual(['modified', 'added', 'deleted']);
  });

  it('flattens files in rendered group order, not backend order', () => {
    expect(flattenReviewFiles(FILES).map((f) => f.path)).toEqual([
      'src/app.tsx',
      'README.md',
      'src/new.ts',
      'old.txt',
    ]);
    expect(firstReviewPath(FILES)).toBe('src/app.tsx');
    expect(firstReviewPath([])).toBeNull();
  });

  it('uses short M/A/D status marks and lowercase wire statuses', () => {
    expect(REVIEW_STATUS_LETTERS).toEqual({ modified: 'M', added: 'A', deleted: 'D' });
    expect(REVIEW_GROUP_LABELS).toEqual({ modified: 'Modified', added: 'Added', deleted: 'Deleted' });
    expect(reviewStatusLabel('modified')).toBe('Modified');
    expect(reviewStatusLabel('added')).toBe('Added');
    expect(reviewStatusLabel('deleted')).toBe('Deleted');
  });

  it('formats the header summary as `N files · +X −Y` (singular for one file)', () => {
    expect(reviewSummary(TOTALS)).toBe('4 files · +44 −12');
    expect(reviewSummary({ files: 1, additions: 1, deletions: 0, truncated: false })).toBe(
      '1 file · +1 −0',
    );
    expect(reviewSummary({ files: 0, additions: 0, deletions: 0, truncated: false })).toBe(
      '0 files · +0 −0',
    );
  });

  it('detects changes only when the review has files', () => {
    expect(hasReviewChanges(review())).toBe(true);
    expect(hasReviewChanges(review({ files: [] }))).toBe(false);
    expect(hasReviewChanges(null)).toBe(false);
  });
});

describe('review keyboard selection', () => {
  it('moves through the flattened group order and wraps at both ends', () => {
    expect(nextReviewPath(FILES, 'src/app.tsx', 1)).toBe('README.md');
    expect(nextReviewPath(FILES, 'README.md', 1)).toBe('src/new.ts');
    expect(nextReviewPath(FILES, 'src/new.ts', 1)).toBe('old.txt');
    expect(nextReviewPath(FILES, 'old.txt', 1)).toBe('src/app.tsx');
    expect(nextReviewPath(FILES, 'src/app.tsx', -1)).toBe('old.txt');
    expect(nextReviewPath(FILES, 'old.txt', -1)).toBe('src/new.ts');
  });

  it('starts at the first file when nothing/unknown is active and handles empty lists', () => {
    expect(nextReviewPath(FILES, null, 1)).toBe('src/app.tsx');
    expect(nextReviewPath(FILES, null, -1)).toBe('src/app.tsx');
    expect(nextReviewPath(FILES, 'missing.txt', -1)).toBe('src/app.tsx');
    expect(nextReviewPath([], null, 1)).toBeNull();
  });

  it('jumps to the first/last rendered file (Home/End)', () => {
    expect(edgeReviewPath(FILES, 'first')).toBe('src/app.tsx');
    expect(edgeReviewPath(FILES, 'last')).toBe('old.txt');
    expect(edgeReviewPath([], 'first')).toBeNull();
    expect(edgeReviewPath([], 'last')).toBeNull();
  });
});

describe('review shortcut', () => {
  const ev = (overrides: Partial<Parameters<typeof isReviewShortcut>[0]>) => ({
    key: 'b',
    metaKey: false,
    ctrlKey: false,
    altKey: false,
    shiftKey: false,
    ...overrides,
  });

  it('is ⌥⌘B (and ⇧⌘R) on macOS — no conflict with ⌘B Home or ⇧⌘B sidebar', () => {
    expect(isReviewShortcut(ev({ metaKey: true, altKey: true }), true)).toBe(true);
    expect(isReviewShortcut(ev({ key: 'R', metaKey: true, shiftKey: true }), true)).toBe(true);
    // ⌘B stays Home, ⇧⌘B stays the sidebar toggle.
    expect(isReviewShortcut(ev({ metaKey: true }), true)).toBe(false);
    expect(isReviewShortcut(ev({ key: 'b', metaKey: true, shiftKey: true }), true)).toBe(false);
    // Plain Ctrl+B / Ctrl+Shift+R are not the macOS chord.
    expect(isReviewShortcut(ev({ ctrlKey: true }), true)).toBe(false);
    expect(isReviewShortcut(ev({ ctrlKey: true, shiftKey: true, key: 'r' }), true)).toBe(false);
    // Extra modifiers disqualify.
    expect(isReviewShortcut(ev({ metaKey: true, altKey: true, shiftKey: true }), true)).toBe(false);
    expect(isReviewShortcut(ev({ metaKey: true, ctrlKey: true, altKey: true }), true)).toBe(false);
  });

  it('is Ctrl+Shift+R elsewhere, matching OpenCode keymap fallbacks', () => {
    expect(isReviewShortcut(ev({ key: 'r', ctrlKey: true, shiftKey: true }), false)).toBe(true);
    expect(isReviewShortcut(ev({ key: 'R', ctrlKey: true, shiftKey: true }), false)).toBe(true);
    expect(isReviewShortcut(ev({ key: 'r', ctrlKey: true }), false)).toBe(false);
    expect(isReviewShortcut(ev({ key: 'r', metaKey: true, shiftKey: true }), false)).toBe(false);
    expect(isReviewShortcut(ev({ key: 'b', ctrlKey: true, altKey: true }), false)).toBe(false);
  });
});

describe('review error copy', () => {
  it('normalizes host strings, Errors and unknown failures into one short line', () => {
    expect(describeReviewError('  failed to review session changes: git broke  ')).toBe(
      'failed to review session changes: git broke',
    );
    expect(describeReviewError(new Error('boom'))).toBe('boom');
    expect(describeReviewError('')).toBe('Could not load changes.');
    expect(describeReviewError(null)).toBe('Could not load changes.');
    expect(describeReviewError({})).toBe('Could not load changes.');
  });
});
