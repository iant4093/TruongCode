// Pure model for the T30 session-wide Review pane: grouping, status marks,
// summary labels, keyboard selection and the OpenCode review shortcut.
import { describe, expect, it } from 'vitest';
import type { ReviewFile, ReviewTotals, SessionReview } from '../contract';
import {
  REVIEW_GROUP_LABELS,
  REVIEW_GROUP_ORDER,
  REVIEW_IGNORE_WHITESPACE_LABEL,
  REVIEW_SOURCE_LABELS,
  REVIEW_SOURCES,
  REVIEW_STATUS_LETTERS,
  REVIEW_WHITESPACE_SESSION_HINT,
  describeReviewError,
  edgeReviewPath,
  firstReviewPath,
  flattenReviewFiles,
  groupReviewFiles,
  hasReviewChanges,
  isReviewShortcut,
  normalizeReviewSource,
  nextReviewPath,
  reviewBaseLabel,
  reviewBaseOptions,
  reviewEmptyMessage,
  reviewIgnoreWhitespaceActive,
  reviewSourceAvailability,
  reviewSourceOf,
  reviewStatusLabel,
  reviewSupportsIgnoreWhitespace,
  reviewSummary,
  selectedReviewBase,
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
    expect(REVIEW_GROUP_ORDER).toEqual(['modified', 'added', 'deleted', 'renamed']);

    // T68: Git renames render in their own group, last, with an R mark.
    const renamed = [
      ...FILES,
      file({ path: 'src/moved.ts', status: 'renamed', old_path: 'src/old-name.ts' }),
    ];
    const renamedGroups = groupReviewFiles(renamed);
    expect(renamedGroups.map((group) => group.status)).toEqual([
      'modified',
      'added',
      'deleted',
      'renamed',
    ]);
    expect(renamedGroups[3]?.label).toBe('Renamed');
    expect(renamedGroups[3]?.files.map((entry) => entry.old_path)).toEqual(['src/old-name.ts']);
    expect(renameLast(renamed).at(-1)).toBe('src/moved.ts');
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

  it('uses short M/A/D/R status marks and lowercase wire statuses', () => {
    expect(REVIEW_STATUS_LETTERS).toEqual({ modified: 'M', added: 'A', deleted: 'D', renamed: 'R' });
    expect(REVIEW_GROUP_LABELS).toEqual({
      modified: 'Modified',
      added: 'Added',
      deleted: 'Deleted',
      renamed: 'Renamed',
    });
    expect(reviewStatusLabel('modified')).toBe('Modified');
    expect(reviewStatusLabel('added')).toBe('Added');
    expect(reviewStatusLabel('deleted')).toBe('Deleted');
    expect(reviewStatusLabel('renamed')).toBe('Renamed');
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

/** Flatten files so a test can assert the rename group renders last. */
function renameLast(files: readonly ReviewFile[]): string[] {
  return flattenReviewFiles(files).map((entry) => entry.path);
}

describe('review sources (T68)', () => {
  it('exposes Session / Uncommitted / Branch / Committed in a fixed order with labels', () => {
    expect(REVIEW_SOURCES).toEqual(['session', 'uncommitted', 'branch', 'committed']);
    expect(REVIEW_SOURCE_LABELS).toEqual({
      session: 'Session',
      uncommitted: 'Uncommitted',
      branch: 'Branch',
      committed: 'Committed',
    });
  });

  it('defaults to the session source for pre-T68 payloads and normalizes unknown values', () => {
    expect(reviewSourceOf(null)).toBe('session');
    expect(reviewSourceOf(review())).toBe('session');
    expect(reviewSourceOf(review({ source: 'uncommitted' }))).toBe('uncommitted');
    expect(reviewSourceOf(review({ source: 'branch' }))).toBe('branch');
    expect(normalizeReviewSource('branch')).toBe('branch');
    expect(normalizeReviewSource('committed')).toBe('committed');
    expect(normalizeReviewSource('uncommitted')).toBe('uncommitted');
    expect(normalizeReviewSource('session')).toBe('session');
    expect(normalizeReviewSource('everything')).toBe('session');
    expect(normalizeReviewSource(null)).toBe('session');
  });

  it('formats branch base labels and per-source empty states', () => {
    expect(reviewBaseLabel('main')).toBe('vs main');
    expect(reviewBaseLabel(' origin/main ')).toBe('vs origin/main');
    expect(reviewBaseLabel(null)).toBe('');
    expect(reviewBaseLabel('   ')).toBe('');
    expect(reviewEmptyMessage('session')).toBe('No session changes yet.');
    expect(reviewEmptyMessage('uncommitted')).toBe('Working tree is clean.');
    expect(reviewEmptyMessage('branch', 'main')).toBe('No changes against main.');
    expect(reviewEmptyMessage('committed', 'main')).toBe('No changes committed against main.');
    expect(reviewEmptyMessage('committed', 'main', true)).toBe('No non-whitespace changes committed against main.');
    expect(reviewEmptyMessage('committed')).toBe('Committed comparison unavailable. Choose a base branch.');
    expect(reviewEmptyMessage('branch', 'origin/main')).toBe('No changes against origin/main.');
    expect(reviewEmptyMessage('branch', null)).toBe('No changes against the base branch.');
    expect(reviewEmptyMessage('branch', '')).toBe('No changes against the base branch.');
  });

  it('derives Git source availability from additive metadata', () => {
    // Pre-T68 payload / mock: unknown, so everything stays selectable.
    expect(reviewSourceAvailability(review())).toEqual({
      uncommitted: true,
      branch: true,
      bases: [],
      note: null,
    });
    // Non-Git workspace: both Git sources disabled with a clean note.
    expect(reviewSourceAvailability(review({ is_git: false, bases: [] }))).toEqual({
      uncommitted: false,
      branch: false,
      bases: [],
      note: 'Not a git repository.',
    });
    // Git repo with bases: all selectable, no note.
    expect(reviewSourceAvailability(review({ is_git: true, bases: ['main', 'release'] }))).toEqual({
      uncommitted: true,
      branch: true,
      bases: ['main', 'release'],
      note: null,
    });
    // Git repo with no candidate base (e.g. unborn): only Branch is disabled.
    expect(reviewSourceAvailability(review({ is_git: true, bases: [] }))).toEqual({
      uncommitted: true,
      branch: false,
      bases: [],
      note: 'No base branch available.',
    });
  });

  it('builds base options and picks the explicit, resolved or auto base', () => {
    const branchReview = review({
      source: 'branch',
      base: 'release',
      bases: ['main', 'release', 'origin/main'],
    });
    expect(reviewBaseOptions(branchReview, null)).toEqual(['release', 'main', 'origin/main']);
    expect(reviewBaseOptions(branchReview, 'origin/main')).toEqual([
      'release',
      'origin/main',
      'main',
    ]);
    expect(reviewBaseOptions(null, 'main')).toEqual(['main']);
    expect(reviewBaseOptions(review({ base: null, bases: ['main'] }), null)).toEqual(['main']);

    // Explicit choice wins; else the host-resolved base; else the auto base.
    expect(selectedReviewBase(branchReview, 'origin/main')).toBe('origin/main');
    expect(selectedReviewBase(branchReview, null)).toBe('release');
    expect(selectedReviewBase(review({ base: null, bases: ['main', 'dev'] }), null)).toBe('main');
    expect(selectedReviewBase(null, null)).toBe('');
    expect(selectedReviewBase(review({ bases: [] }), '  ')).toBe('');
  });
});

describe('T102 — ignore-whitespace helpers + filtered empty-state copy', () => {
  it('supports only the Git-backed sources and keeps Session honest', () => {
    expect(REVIEW_IGNORE_WHITESPACE_LABEL).toBe('Ignore whitespace');
    expect(REVIEW_WHITESPACE_SESSION_HINT).toBe(
      'Ignore whitespace applies to Uncommitted, Branch and Committed reviews.',
    );
    expect(reviewSupportsIgnoreWhitespace('uncommitted')).toBe(true);
    expect(reviewSupportsIgnoreWhitespace('branch')).toBe(true);
    expect(reviewSupportsIgnoreWhitespace('committed')).toBe(true);
    expect(reviewSupportsIgnoreWhitespace('session')).toBe(false);
    expect(reviewIgnoreWhitespaceActive(true, 'uncommitted')).toBe(true);
    expect(reviewIgnoreWhitespaceActive(true, 'branch')).toBe(true);
    // The Session snapshot source never applies or sends the flag.
    expect(reviewIgnoreWhitespaceActive(true, 'session')).toBe(false);
    expect(reviewIgnoreWhitespaceActive(false, 'uncommitted')).toBe(false);
  });

  it('uses non-whitespace empty-state copy only when the filter is active', () => {
    expect(reviewEmptyMessage('uncommitted')).toBe('Working tree is clean.');
    expect(reviewEmptyMessage('uncommitted', null, true)).toBe(
      'No non-whitespace changes in the working tree.',
    );
    expect(reviewEmptyMessage('branch', 'main', true)).toBe(
      'No non-whitespace changes against main.',
    );
    expect(reviewEmptyMessage('branch', null, true)).toBe(
      'No non-whitespace changes against the base branch.',
    );
    // Session never gets the filtered wording even if the flag is passed.
    expect(reviewEmptyMessage('session', null, true)).toBe('No session changes yet.');
    // Default (off) copy is unchanged.
    expect(reviewEmptyMessage('branch', 'main')).toBe('No changes against main.');
  });
});
