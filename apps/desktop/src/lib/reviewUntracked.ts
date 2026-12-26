import type { ReviewFile, SessionReview } from '../contract';
import { validTabPath } from './fileTabs';

export const unavailableUntracked = 'This folder is unavailable. Choose a visible folder in the current checkout.';
const bytes = (text: string) => new TextEncoder().encode(text).length;

/** No trimming or path rewriting. The native reader rechecks the exact
 * directory, permissions, Git checkout and session before returning. */
export function untrackedPath(path: unknown, folder = true): path is string {
  if (!validTabPath(path) || bytes(path) > (folder ? 1024 : 4096) ||
      /[\p{Cc}\p{Bidi_Control}\uFFFD\\:?*"<>|]/u.test(path)) return false;
  const parts = path.split('/');
  return parts.length <= 64 && parts.every(part => !!part && bytes(part) <= 255 && !part.startsWith('.') &&
    !/[. ]$/.test(part) && !/^(?:con|prn|aux|nul|conin\$|conout\$|git~1|com[0-9¹²³]|lpt[0-9¹²³]) *(?:\.|$)/i.test(part));
}

/** Existing rows are suggestions, never proof that a directory exists or
 * has untracked content. Avoid carrying a catalog into another review. */
export function untrackedChoices(files: readonly ReviewFile[]): string[] {
  const choices = new Set<string>();
  for (const file of files) {
    if (file.status !== 'added' || !untrackedPath(file.path, false)) continue;
    let directory = file.path;
    while (directory.includes('/')) {
      directory = directory.slice(0, directory.lastIndexOf('/'));
      if (choices.has(directory)) break;
      if (untrackedPath(directory)) choices.add(directory);
      if (choices.size >= 100) return [...choices].sort();
    }
  }
  return [...choices].sort();
}

export function exactUntracked(
  review: SessionReview, session: string | null, folder: string,
): boolean {
  if (review?.session_id !== (session ?? '00000000-0000-0000-0000-000000000000') ||
      review.source !== 'uncommitted' || review.is_git !== true || review.review_ticket !== undefined ||
      review.ignore_whitespace || review.baseline != null || review.base != null || review.label != null ||
      review.current_branch != null || review.bases?.length || !Array.isArray(review.files) ||
      review.files.length > 200 || review.totals?.files !== review.files.length ||
      review.totals.deletions !== 0 || typeof review.totals.truncated !== 'boolean') return false;
  const seen = new Set<string>();
  let additions = 0;
  let size = 0;
  for (const file of review.files) {
    if (!untrackedPath(file?.path, false) || !file.path.startsWith(folder + '/') || seen.has(file.path) ||
        file.old_path != null || file.status !== 'added' || !Number.isSafeInteger(file.additions) ||
        file.additions < 0 || file.deletions !== 0 || typeof file.binary !== 'boolean' ||
        typeof file.truncated !== 'boolean' || (file.truncated && !review.totals.truncated) ||
        typeof file.diff !== 'string' || file.diff.length > 65536 || (file.binary && !!file.diff)) return false;
    const length = bytes(file.diff);
    size += length;
    if (length > 65536 || size > 512 * 1024) return false;
    seen.add(file.path);
    additions += file.additions;
  }
  return Number.isSafeInteger(additions) && additions === review.totals.additions;
}
