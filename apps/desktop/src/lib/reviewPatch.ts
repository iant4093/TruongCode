// T92 — copy / export a real unified patch from Review data.
//
// Use the exact host patch where a session preview hides CRLF changes.
// Each complete file section is a single-file
// unified patch (`git diff` output: `diff --git`, `---`, `+++`, hunks, plus
// `new file mode` / `rename from` / `rename to` headers for Git sources).
// Building the review patch is therefore a lossless concatenation of the
// per-file diffs — never a re-diff and never fabricated hunks.
//
// Honest edge cases:
//   * binary files arrive with `binary: true` and an empty `diff`; we emit a
//     standard-looking `diff --git` + `Binary files … differ` marker so the
//     patch is not silent about them. It is a marker, not an applicable Git
//     binary patch (no blob data is available in the review DTO).
//   * truncated/clamped diffs (`truncated: true`) are included as returned and
//     flagged in the toast/summary; they may not apply cleanly.
//   * headerless unified diffs (older mocks/tests) get a `diff --git` header
//     derived from the review's own old/new paths — the hunk bytes stay exact.
//
// The same assembly (and the 8 MiB cap + atomic `.patch` write) is mirrored in
// Rust (`apps/desktop/src-tauri/src/review_patch.rs`) so **Export patch**
// re-reads the review from the live source and writes server-built content.

import type { ReviewFile, ReviewSource } from '../contract';
import { exportPathBasename } from './sessionExport';

/** Mirrors the backend export cap (8 MiB); review payloads themselves are ≤512 KiB. */
export const REVIEW_PATCH_MAX_BYTES = 8 * 1024 * 1024;

/** Review patch assembly result plus honest per-file counters for toasts. */
export interface ReviewPatchBuild {
  /** Unified patch text; `''` when nothing can be patched. */
  text: string;
  /** File sections written (text diffs + binary markers). */
  files: number;
  /** Binary files represented by an honest marker (not an applicable patch). */
  binary: number;
  /** Files whose diff hit a review bound (`truncated: true`). */
  truncated: number;
  /** Files with no textual diff and no binary marker (omitted). */
  skipped: number;
}

/** Per-file patch counters (shared shape with the backend export result). */
export interface ReviewPatchSummary {
  binary: number;
  truncated: number;
  skipped: number;
}

/** Git C-style quoting for a path token only when it needs it. */
function quoteGitPath(prefix: string, path: string): string {
  const raw = `${prefix}${path}`;
  // Spaces stay unquoted (matching `git diff`); quotes, backslashes and
  // control characters use C-style quoting so headers cannot be split.
  if (!/["\\\u0000-\u001f\u007f]/.test(raw)) return raw;
  let escaped = '';
  for (const char of raw) {
    const code = char.codePointAt(0) ?? 0;
    if (char === '\\') escaped += '\\\\';
    else if (char === '"') escaped += '\\"';
    else if (char === '\t') escaped += '\\t';
    else if (char === '\n') escaped += '\\n';
    else if (char === '\r') escaped += '\\r';
    else if (code < 0x20 || code === 0x7f) {
      escaped += `\\${code.toString(8).padStart(3, '0')}`;
    } else escaped += char;
  }
  return `"${escaped}"`;
}

/** Old/new paths for `diff --git` headers (review metadata, never invented). */
function headerPaths(file: ReviewFile): { oldPath: string; newPath: string } {
  const oldPath = (file.old_path ?? '').trim().length > 0 ? (file.old_path as string) : file.path;
  return { oldPath, newPath: file.path };
}

/**
 * A real host diff already starts with `diff --git`; a headerless unified diff
 * (`---`/`+++` only, e.g. older mocks) gets the matching `diff --git` line
 * derived from the review row's own paths. Hunk bytes are never rewritten.
 */
export function ensurePatchFileHeader(file: ReviewFile, diff: string): string {
  if (/^diff --git /m.test(diff.split('\n', 1)[0] ?? '')) return diff;
  if (!/^--- /.test(diff) || !/^\+\+\+ /m.test(diff)) return diff;
  const { oldPath, newPath } = headerPaths(file);
  return `diff --git ${quoteGitPath('a/', oldPath)} ${quoteGitPath('b/', newPath)}\n${diff}`;
}

/**
 * Honest binary marker for a binary review file (empty `diff`): the standard
 * `diff --git` + `Binary files … differ` lines. Not an applicable Git binary
 * patch — the review DTO carries no binary blob data.
 */
export function binaryPatchMarker(file: ReviewFile): string {
  const { oldPath, newPath } = headerPaths(file);
  const explicitOld = (file.old_path ?? '').trim().length > 0;
  // A copy is reported as `added` with `old_path` set; a real new file has no
  // old path (and therefore /dev/null in the marker).
  const copied = file.status === 'added' && explicitOld && oldPath !== newPath;
  const renamed = file.status === 'renamed' && explicitOld && oldPath !== newPath;
  const oldRef =
    file.status === 'added' && !copied ? '/dev/null' : quoteGitPath('a/', oldPath);
  const newRef = file.status === 'deleted' ? '/dev/null' : quoteGitPath('b/', newPath);
  const detail = copied
    ? `copy from ${quoteGitPath('', oldPath)}\ncopy to ${quoteGitPath('', newPath)}\n`
    : renamed
      ? `rename from ${quoteGitPath('', oldPath)}\nrename to ${quoteGitPath('', newPath)}\n`
      : '';
  return `diff --git ${quoteGitPath('a/', oldPath)} ${quoteGitPath('b/', newPath)}\n${detail}Binary files ${oldRef} and ${newRef} differ\n`;
}

/** One file's patch section, or `null` when the review row has no content. */
function filePatchPart(file: ReviewFile): { text: string; binary: boolean } | null {
  const diff = typeof file.diff === 'string' ? file.diff : '';
  if (diff.trim().length > 0) {
    return { text: ensurePatchFileHeader(file, diff), binary: false };
  }
  if (file.binary) {
    return { text: binaryPatchMarker(file), binary: true };
  }
  return null;
}

/** Append one patch section, keeping sections newline-separated and exact. */
function appendPart(text: string, part: string): string {
  const separator = text.length > 0 && !text.endsWith('\n') ? '\n' : '';
  return `${text}${separator}${part}`;
}

/**
 * Build the unified patch for a set of review files (the whole review, or one
 * `[file]` for Copy/Export file patch). Pure and deterministic.
 */
export function buildReviewPatch(
  files: readonly ReviewFile[],
  exact?: Readonly<Record<string, string>>,
): ReviewPatchBuild {
  let text = '';
  let included = 0;
  let binary = 0;
  let truncated = 0;
  let skipped = 0;
  for (const file of files) {
    if (file.truncated) truncated += 1;
    // A repository can contain files called constructor or __proto__.
    // Never use a preview hunk when the exact patch exceeded its budget.
    const raw = !file.binary && exact ? Object.getOwnPropertyDescriptor(exact, file.path) : undefined;
    const part = !raw ? filePatchPart(file)
      : typeof raw.value === 'string' && raw.value.startsWith('diff --git ') && raw.value.endsWith('\n')
        ? { text: raw.value, binary: false } : null;
    if (part === null) {
      skipped += 1;
      continue;
    }
    text = appendPart(text, part.text);
    included += 1;
    if (part.binary) binary += 1;
  }
  if (text.length > 0 && !text.endsWith('\n')) text += '\n';
  return { text, files: included, binary, truncated, skipped };
}

/** Build the patch for one selected file. */
export function buildFilePatch(file: ReviewFile): ReviewPatchBuild {
  return buildReviewPatch([file]);
}

/** Longest stem kept in a default patch filename (Unicode code points). */
export const REVIEW_PATCH_NAME_MAX_CHARS = 72;

function sanitizePatchStem(raw: string): string {
  const cleaned = raw
    .normalize('NFC')
    .replace(/[\u0000-\u001f\u007f]/g, ' ')
    .replace(/[\\/:*?"<>|]/g, ' ')
    .replace(/\.{2,}/g, ' ')
    .replace(/\s+/g, '-')
    .replace(/[.\-\s]+$/g, '')
    .replace(/^[.\-\s]+/g, '');
  const capped = Array.from(cleaned).slice(0, REVIEW_PATCH_NAME_MAX_CHARS).join('').replace(/[.\-\s]+$/g, '');
  return capped.length > 0 ? capped : 'file';
}

/**
 * Deterministic default filename for a patch export:
 * `review-<source>.patch` for the whole review, or
 * `review-<file basename>.patch` for a single file (sanitized, capped).
 */
export function reviewPatchFilename(source: ReviewSource, file?: string | null, page?: number): string {
  if (typeof file === 'string' && file.trim().length > 0) {
    return `review-${sanitizePatchStem(exportPathBasename(file.trim()))}.patch`;
  }
  // Distinct suggestions keep consecutive page exports from targeting the same file.
  if (page !== undefined && Number.isSafeInteger(page) && page > 0) return `review-${source}-page-${page}.patch`;
  return `review-${source}.patch`;
}

/** Default save-dialog path: the patch filename inside the current workspace. */
export function defaultReviewPatchPath(
  workspacePath: string,
  source: ReviewSource,
  file?: string | null,
  page?: number,
): string {
  const filename = reviewPatchFilename(source, file, page);
  const workspace = workspacePath.trim();
  if (workspace.length === 0) return filename;
  const base = workspace.replace(/[\\/]+$/, '');
  if (base.length > 0) return `${base}/${filename}`;
  return `${workspace[0] === '\\' ? '\\' : '/'}${filename}`;
}

/** Honest parenthetical for partial / binary / omitted files. */
export function reviewPatchWarningSuffix(summary: ReviewPatchSummary): string {
  const parts: string[] = [];
  if (summary.binary > 0) {
    parts.push(`${summary.binary} binary ${summary.binary === 1 ? 'file marked' : 'files marked'}`);
  }
  if (summary.truncated > 0) parts.push(`${summary.truncated} truncated`);
  if (summary.skipped > 0) parts.push(`${summary.skipped} skipped`);
  return parts.length > 0 ? ` (${parts.join(', ')})` : '';
}

// A review can omit entire paths even when every loaded section is complete.
// Its scope is separate from the counters for the sections actually returned.
export function reviewPatchCopiedToast(summary: ReviewPatchSummary, partial = false): string {
  return `${partial ? 'Partial patch' : 'Patch'} copied${reviewPatchWarningSuffix(summary)}.`;
}

/** Success toast after export: `Patch saved to <basename>.` (+ warnings). */
export function reviewPatchSavedToast(
  savedPath: string,
  summary: ReviewPatchSummary,
  partial = false,
): string {
  const label = partial ? 'Partial patch' : 'Patch';
  return `${label} saved to ${exportPathBasename(savedPath)}${reviewPatchWarningSuffix(summary)}.`;
}
