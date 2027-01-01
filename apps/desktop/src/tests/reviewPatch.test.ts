// T92 — unit tests for unified patch assembly from Review data:
// exact host-diff concatenation, derived `diff --git` headers for headerless
// fixtures, honest binary markers for add/delete/rename, newline separation,
// single-file patches, truncated/skipped counters, default filenames/paths and
// copy/save toast copy.
import { describe, expect, it } from 'vitest';
import type { ReviewFile } from '../contract';
import {
  binaryPatchMarker,
  buildFilePatch,
  buildReviewPatch,
  defaultReviewPatchPath,
  ensurePatchFileHeader,
  REVIEW_PATCH_MAX_BYTES,
  reviewPatchCopiedToast,
  reviewPatchFilename,
  reviewPatchSavedToast,
  reviewPatchWarningSuffix,
} from '../lib/reviewPatch';

const APP_DIFF =
  'diff --git a/src/app.ts b/src/app.ts\nindex 1111111..2222222 100644\n--- a/src/app.ts\n+++ b/src/app.ts\n@@ -1,2 +1,2 @@\n-old\n+new\n';
const ADDED_DIFF =
  'diff --git a/src/new.ts b/src/new.ts\nnew file mode 100644\nindex 0000000..3333333\n--- /dev/null\n+++ b/src/new.ts\n@@ -0,0 +1,2 @@\n+one\n+two\n';
const DELETED_DIFF =
  'diff --git a/src/old.ts b/src/old.ts\ndeleted file mode 100644\nindex 4444444..0000000\n--- a/src/old.ts\n+++ /dev/null\n@@ -1 +0,0 @@\n-gone\n';
const RENAME_DIFF =
  'diff --git a/src/old-name.ts b/src/new-name.ts\nsimilarity index 90%\nrename from src/old-name.ts\nrename to src/new-name.ts\n--- a/src/old-name.ts\n+++ b/src/new-name.ts\n@@ -1 +1 @@\n-const name = 1;\n+const name = 2;\n';

function reviewFile(
  path: string,
  overrides: Partial<ReviewFile> = {},
): ReviewFile {
  return {
    path,
    status: 'modified',
    additions: 1,
    deletions: 1,
    diff: APP_DIFF,
    binary: false,
    truncated: false,
    ...overrides,
  };
}

describe('buildReviewPatch — real unified patch from review data', () => {
  it('concatenates host diffs byte-for-byte with no fabricated headers or hunks', () => {
    const files = [
      reviewFile('src/app.ts'),
      reviewFile('src/new.ts', {
        status: 'added',
        additions: 2,
        deletions: 0,
        diff: ADDED_DIFF,
      }),
      reviewFile('src/old.ts', {
        status: 'deleted',
        additions: 0,
        deletions: 1,
        diff: DELETED_DIFF,
      }),
    ];
    const patch = buildReviewPatch(files);
    expect(patch.text).toBe(APP_DIFF + ADDED_DIFF + DELETED_DIFF);
    expect(patch).toMatchObject({
      files: 3,
      binary: 0,
      truncated: 0,
      skipped: 0,
    });
    // Each host diff appears exactly once and verbatim.
    expect(patch.text.split(APP_DIFF)).toHaveLength(2);
    expect(patch.text.split(ADDED_DIFF)).toHaveLength(2);
    expect(patch.text.split(DELETED_DIFF)).toHaveLength(2);
    expect(patch.text.endsWith('\n')).toBe(true);
    // No invented index lines / extra hunks.
    expect(patch.text.match(/^index /gm)).toHaveLength(3);
    expect(patch.text.match(/^diff --git /gm)).toHaveLength(3);
    expect(patch.text.match(/^@@ /gm)).toHaveLength(3);
  });

  it('keeps rename/copy headers and paths exactly as the host returned them', () => {
    const rename = reviewFile('src/new-name.ts', {
      status: 'renamed',
      old_path: 'src/old-name.ts',
      additions: 1,
      deletions: 1,
      diff: RENAME_DIFF,
    });
    const patch = buildReviewPatch([rename]);
    expect(patch.text).toBe(RENAME_DIFF);
    expect(patch.text).toContain('diff --git a/src/old-name.ts b/src/new-name.ts');
    expect(patch.text).toContain('rename from src/old-name.ts');
    expect(patch.text).toContain('rename to src/new-name.ts');
    expect(patch.text).not.toContain('/dev/null');
  });

  it('normalizes only the section separator / final newline', () => {
    const unterminated = 'diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-a\n+b';
    const second = 'diff --git a/b.txt b/b.txt\n--- a/b.txt\n+++ b/b.txt\n@@ -1 +1 @@\n-c\n+d\n';
    const patch = buildReviewPatch([
      reviewFile('a.txt', { diff: unterminated }),
      reviewFile('b.txt', { diff: second }),
    ]);
    expect(patch.text).toBe(`${unterminated}\n${second}`);
    expect(patch.text.endsWith('\n')).toBe(true);
    // A one-file patch without a trailing newline gets exactly one.
    const single = buildReviewPatch([reviewFile('a.txt', { diff: unterminated })]);
    expect(single.text).toBe(`${unterminated}\n`);
  });

  it('returns an empty patch for a clean/empty review', () => {
    const patch = buildReviewPatch([]);
    expect(patch).toEqual({ text: '', files: 0, binary: 0, truncated: 0, skipped: 0 });
  });

  it('skips binary/empty anomalies without content and counts them honestly', () => {
    const skipped = reviewFile('src/empty.txt', {
      diff: '',
      binary: false,
      truncated: false,
    });
    const patch = buildReviewPatch([skipped]);
    expect(patch.text).toBe('');
    expect(patch).toMatchObject({ files: 0, skipped: 1 });
  });
});

describe('headerless diffs get a derived diff --git header (hunks untouched)', () => {
  const HEADERLESS =
    '--- a/src/app.ts\n+++ b/src/app.ts\n@@ -1,2 +1,2 @@\n-old\n+new\n';

  it('prepends diff --git derived from the review row paths', () => {
    const file = reviewFile('src/app.ts', { diff: HEADERLESS });
    expect(ensurePatchFileHeader(file, HEADERLESS)).toBe(
      `diff --git a/src/app.ts b/src/app.ts\n${HEADERLESS}`,
    );
    const patch = buildReviewPatch([file]);
    expect(patch.text).toBe(`diff --git a/src/app.ts b/src/app.ts\n${HEADERLESS}`);
    expect(patch.text).toContain('@@ -1,2 +1,2 @@\n-old\n+new\n');
  });

  it('uses old_path for renames and leaves already-headered diffs alone', () => {
    const renamed = reviewFile('src/new-name.ts', {
      status: 'renamed',
      old_path: 'src/old-name.ts',
      diff: HEADERLESS,
    });
    expect(ensurePatchFileHeader(renamed, HEADERLESS)).toBe(
      `diff --git a/src/old-name.ts b/src/new-name.ts\n${HEADERLESS}`,
    );
    expect(ensurePatchFileHeader(reviewFile('src/app.ts'), APP_DIFF)).toBe(APP_DIFF);
    // Nothing to derive from: returned unchanged (never invent paths).
    expect(ensurePatchFileHeader(reviewFile('src/app.ts'), '@@ -1 +1 @@\n-a\n+b\n')).toBe(
      '@@ -1 +1 @@\n-a\n+b\n',
    );
  });

  it('quotes only paths that need Git C-style quoting in derived headers', () => {
    const spaced = reviewFile('docs/my file.md', { diff: HEADERLESS });
    expect(ensurePatchFileHeader(spaced, HEADERLESS)).toBe(
      `diff --git a/docs/my file.md b/docs/my file.md\n${HEADERLESS}`,
    );
    const quoted = reviewFile('src/weird "name".ts', { diff: HEADERLESS });
    expect(ensurePatchFileHeader(quoted, HEADERLESS)).toBe(
      `diff --git "a/src/weird \\"name\\".ts" "b/src/weird \\"name\\".ts"\n${HEADERLESS}`,
    );
  });
});

describe('binary files — honest markers, never fabricated binary patches', () => {
  const binary = (
    path: string,
    status: ReviewFile['status'],
    oldPath: string | null = null,
  ): ReviewFile =>
    reviewFile(path, {
      status,
      old_path: oldPath,
      additions: 0,
      deletions: 0,
      diff: '',
      binary: true,
    });

  it('marks added, deleted and renamed binary files with /dev/null where real', () => {
    expect(binaryPatchMarker(binary('assets/logo.png', 'added'))).toBe(
      'diff --git a/assets/logo.png b/assets/logo.png\nBinary files /dev/null and b/assets/logo.png differ\n',
    );
    expect(binaryPatchMarker(binary('assets/old.png', 'deleted'))).toBe(
      'diff --git a/assets/old.png b/assets/old.png\nBinary files a/assets/old.png and /dev/null differ\n',
    );
    expect(binaryPatchMarker(binary('assets/new.bin', 'renamed', 'assets/old.bin'))).toBe(
      'diff --git a/assets/old.bin b/assets/new.bin\nrename from assets/old.bin\nrename to assets/new.bin\nBinary files a/assets/old.bin and b/assets/new.bin differ\n',
    );
    // A copy is `added` with old_path set: keep the source path, never /dev/null.
    expect(binaryPatchMarker(binary('assets/copy.bin', 'added', 'assets/source.bin'))).toBe(
      'diff --git a/assets/source.bin b/assets/copy.bin\ncopy from assets/source.bin\ncopy to assets/copy.bin\nBinary files a/assets/source.bin and b/assets/copy.bin differ\n',
    );
    expect(binaryPatchMarker(binary('assets/same.png', 'modified'))).toBe(
      'diff --git a/assets/same.png b/assets/same.png\nBinary files a/assets/same.png and b/assets/same.png differ\n',
    );
  });

  it('mixes text diffs and binary markers in file order and counts them', () => {
    const files = [
      reviewFile('src/app.ts'),
      binary('assets/logo.png', 'added'),
      binary('assets/gone.bin', 'deleted'),
    ];
    const patch = buildReviewPatch(files);
    const expectedBinary =
      'diff --git a/assets/logo.png b/assets/logo.png\nBinary files /dev/null and b/assets/logo.png differ\n' +
      'diff --git a/assets/gone.bin b/assets/gone.bin\nBinary files a/assets/gone.bin and /dev/null differ\n';
    expect(patch.text).toBe(APP_DIFF + expectedBinary);
    expect(patch).toMatchObject({ files: 3, binary: 2, truncated: 0, skipped: 0 });
    // Never claims binary payloads we do not have.
    expect(patch.text).not.toContain('GIT binary patch');
    expect(patch.text).not.toContain('literal ');
    expect(patch.text.match(/^@@ /gm)).toHaveLength(1);
  });

  it('prefers a real diff if a binary row unexpectedly carries one', () => {
    const odd = reviewFile('assets/odd.png', { binary: true, diff: APP_DIFF });
    const patch = buildReviewPatch([odd]);
    expect(patch.text).toBe(APP_DIFF);
    expect(patch.binary).toBe(0);
  });
});

describe('single-file patch, truncation counters and per-file toasts', () => {
  it('builds only the selected file', () => {
    const app = reviewFile('src/app.ts');
    const added = reviewFile('src/new.ts', {
      status: 'added',
      additions: 2,
      deletions: 0,
      diff: ADDED_DIFF,
    });
    const patch = buildFilePatch(added);
    expect(patch.text).toBe(ADDED_DIFF);
    expect(patch.files).toBe(1);
    expect(buildReviewPatch([app, added]).text).toBe(APP_DIFF + ADDED_DIFF);
  });

  it('counts truncated files (included or skipped) and skipped empties', () => {
    const truncatedIncluded = reviewFile('src/big.ts', {
      diff: 'diff --git a/src/big.ts b/src/big.ts\n--- a/src/big.ts\n+++ b/src/big.ts\n@@ -1 +1 @@\n-a\n+b\n',
      truncated: true,
    });
    const truncatedSkipped = reviewFile('src/omitted.ts', {
      diff: '',
      truncated: true,
    });
    const patch = buildReviewPatch([
      reviewFile('src/app.ts'),
      truncatedIncluded,
      truncatedSkipped,
    ]);
    expect(patch).toMatchObject({ files: 2, truncated: 2, skipped: 1 });
    expect(patch.text).toContain('src/big.ts');
    expect(patch.text).not.toContain('src/omitted.ts');
  });

  it('distinguishes omitted paths from warnings about the returned sections', () => {
    const summary = { binary: 1, truncated: 2, skipped: 3 };
    const warnings = ' (1 binary file marked, 2 truncated, 3 skipped).';
    expect(reviewPatchCopiedToast(summary, true)).toBe('Partial patch copied' + warnings);
    expect(reviewPatchSavedToast('/out/a.patch', summary, true)).toBe('Partial patch saved to a.patch' + warnings);
    expect(reviewPatchCopiedToast(summary)).toBe('Patch copied' + warnings);
  });

  it('warns honestly in copy/saved toasts when binary/truncated/skipped exist', () => {
    const clean = { binary: 0, truncated: 0, skipped: 0 };
    expect(reviewPatchCopiedToast(clean)).toBe('Patch copied.');
    expect(reviewPatchSavedToast('/repo/review-session.patch', clean)).toBe(
      'Patch saved to review-session.patch.',
    );
    expect(reviewPatchWarningSuffix({ binary: 1, truncated: 0, skipped: 0 })).toBe(
      ' (1 binary file marked)',
    );
    expect(reviewPatchWarningSuffix({ binary: 2, truncated: 1, skipped: 1 })).toBe(
      ' (2 binary files marked, 1 truncated, 1 skipped)',
    );
    expect(reviewPatchCopiedToast({ binary: 1, truncated: 0, skipped: 0 })).toBe(
      'Patch copied (1 binary file marked).',
    );
    expect(
      reviewPatchSavedToast('C:\\repo\\review-branch.patch', {
        binary: 0,
        truncated: 2,
        skipped: 1,
      }),
    ).toBe('Patch saved to review-branch.patch (2 truncated, 1 skipped).');
  });
});

describe('default export filename and path', () => {
  it('suggests distinct names for bounded pages while leaving per-file names unchanged', () => {
    expect(defaultReviewPatchPath('/work', 'session', null, 1)).toBe('/work/review-session-page-1.patch');
    expect(defaultReviewPatchPath('C:/work', 'uncommitted', null, 2)).toBe('C:/work/review-uncommitted-page-2.patch');
    expect(reviewPatchFilename('branch', 'src/app.ts', 2)).toBe('review-app.ts.patch');
    expect(reviewPatchFilename('committed', null, NaN)).toBe('review-committed.patch');
  });

  it('uses review-<source>.patch for the whole review', () => {
    expect(reviewPatchFilename('session')).toBe('review-session.patch');
    expect(reviewPatchFilename('uncommitted')).toBe('review-uncommitted.patch');
    expect(reviewPatchFilename('branch')).toBe('review-branch.patch');
    expect(reviewPatchFilename('session', null)).toBe('review-session.patch');
    expect(reviewPatchFilename('session', '  ')).toBe('review-session.patch');
  });

  it('derives a safe per-file name from the basename and caps its length', () => {
    expect(reviewPatchFilename('uncommitted', 'src/ReviewDiff.tsx')).toBe(
      'review-ReviewDiff.tsx.patch',
    );
    const weird = reviewPatchFilename('branch', 'src/weird name?.tsx');
    expect(weird.startsWith('review-')).toBe(true);
    expect(weird.endsWith('.tsx.patch')).toBe(true);
    expect(weird).not.toMatch(/[\\/:*?"<>|]/);
    expect(weird).not.toContain('?');
    const long = reviewPatchFilename('session', `src/${'a'.repeat(200)}.ts`);
    expect(long.length).toBeLessThanOrEqual('review-'.length + 72 + '.patch'.length);
    expect(long.endsWith('.patch')).toBe(true);
    expect(reviewPatchFilename('session', 'src/..')).toMatch(/^review-.+\.patch$/);
  });

  it('opens the dialog in the workspace and handles trailing slashes / roots', () => {
    expect(defaultReviewPatchPath('/repo/alpha', 'session')).toBe(
      '/repo/alpha/review-session.patch',
    );
    expect(defaultReviewPatchPath('/repo/alpha/', 'uncommitted', 'src/app.ts')).toBe(
      '/repo/alpha/review-app.ts.patch',
    );
    expect(defaultReviewPatchPath('', 'branch')).toBe('review-branch.patch');
    expect(defaultReviewPatchPath('   ', 'branch')).toBe('review-branch.patch');
    expect(defaultReviewPatchPath('/', 'session')).toBe('/review-session.patch');
    expect(defaultReviewPatchPath('C:\\repo\\', 'session')).toBe(
      'C:\\repo/review-session.patch',
    );
  });

  it('documents the 8 MiB export cap shared with the host', () => {
    expect(REVIEW_PATCH_MAX_BYTES).toBe(8 * 1024 * 1024);
  });
});

it('keeps raw context, including CRLF, out of preview counts but in the exact copied patch', () => {
  const preview = reviewFile('src/app.ts');
  const raw = APP_DIFF.replace('-old\n+new', '-old\r\n+new');
  const endings = { 'src/app.ts': raw };
  expect(buildReviewPatch([preview], endings)).toMatchObject({ text: raw, files: 1, skipped: 0 });
  expect(preview.diff).toBe(APP_DIFF);
  const omitted = buildReviewPatch([{ ...preview, truncated: true }], { 'src/app.ts': '' });
  expect(omitted).toMatchObject({ text: '', files: 0, skipped: 1, truncated: 1 });
  expect(buildReviewPatch([preview], { 'SRC/app.ts': raw }).text).toBe(APP_DIFF);
  expect(buildReviewPatch([preview], { 'src/app.ts': 'partial' }).text).toBe('');
});

it('does not treat inherited keys or an unrelated line-ending patch as reviewed content', () => {
  const weird = reviewFile('__proto__', { diff: '' });
  const raw = APP_DIFF.replaceAll('src/app.ts', '__proto__');
  expect(buildReviewPatch([weird], { other: raw }).text).toBe('');
  expect(buildReviewPatch([weird], { ['__proto__']: raw }).text).toBe(raw);
  const inherited = Object.create({ ['__proto__']: raw });
  expect(buildReviewPatch([weird], inherited).text).toBe('');
});
