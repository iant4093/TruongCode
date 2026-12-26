import type { WorktreeCreateResult, WorktreeList, WorktreeSettings } from '../contract';
import { sanitizeNotificationText } from './notifications';
import { absoluteCheckoutPath, checkoutRoot } from './worktreeChoice';
import { draftAt, patchDraft, replaceSavedDraftQueue, type DraftBook } from './workspaceDrafts';
import { validateWorktreeName, worktreeBaseOptions, worktreeBranchName, worktreeSettingsMatch } from './worktrees';

/** A one-use suggestion, never a clipboard or a second storage location for prompt text. */
export interface WorktreeDraftOffer {
  source: string;
  destination: string;
  epoch: number;
}

/** The native opener has nothing to review until Git lists a second
 * checkout. The post-create list must always include a fresh ticket. */
export function worktreeDraftSource(list: WorktreeList | null, source: string) {
  return !!checkoutRoot(list, source) && !!list && (list.worktrees.length === 1 || !!list.review_id);
}

/** Err on the side of leaving a draft alone. In particular, references,
 * commands and staged context could mean something else in a new checkout. */
export function plainWorktreeDraft(book: DraftBook, source: string, draft: string) {
  if (!draft.trim() || draft.length > 16_384 || book.unassigned ||
      /[\u0000-\u0008\u000b-\u001f\u007f-\u009f\p{Cf}\p{Cs}\ufffd]/u.test(draft) ||
      /[@$#\/\\\x60\[\]<>]|^\s*!/m.test(draft) ||
      /secret|token|authorization|auth\s*[:=]|bearer |cookie|credential|password|passwd|passphrase|private.key|api[ _-]?key|access[ _-]?key|session[ _-]?id/i.test(draft) ||
      /(?:gh[pousr]_|github_pat_|xox[baprs]-|AKIA|ASIA)[\w-]+|[a-z0-9+]{32}/i.test(draft) ||
      sanitizeNotificationText(draft, '', draft.length).includes('[redacted]')) return false;
  const saved = draftAt(book, source);
  return saved?.text === draft && !saved.queue && !saved.held;
}

/** Capture the intended new path before creation. A pre-existing checkout,
 * draft, or subdirectory of a checkout never participates. */
export function prepareWorktreeDraft(
  book: DraftBook, source: string, list: WorktreeList, name: string, epoch: number,
): WorktreeDraftOffer | undefined {
  if (validateWorktreeName(name) || !worktreeDraftSource(list, source) ||
      !absoluteCheckoutPath(list.worktrees_dir)) return;
  const destination = list.worktrees_dir.replace(/\/$/, '') + '/' + name;
  if (!absoluteCheckoutPath(destination) || draftAt(book, destination) ||
      list.worktrees.some(row => row.path === destination || row.branch === worktreeBranchName(name))) return;
  return { source, destination, epoch };
}

/** A successful create may still have changed branch, failed startup, or
 * been replaced by another checkout before the native inventory refresh. */
export function confirmedWorktreeDraft(
  offer: WorktreeDraftOffer, before: WorktreeList, settings: WorktreeSettings, base: string,
  created: WorktreeCreateResult, after: WorktreeList, fresh: WorktreeSettings | null,
) {
  if (!fresh || !after.review_id || before.repo_root !== checkoutRoot(after, offer.source) ||
      before.worktrees_dir !== after.worktrees_dir || !worktreeSettingsMatch(after, fresh) ||
      settings.config_path !== fresh.config_path || settings.startup !== fresh.startup ||
      !worktreeBaseOptions(after.branches).some(option => option.value === base)) return false;
  const { worktree, startup } = created;
  if (settings.startup.trim()
    ? startup.status !== 'ok' || startup.exit_code !== 0
    : startup.status !== 'skipped' || startup.exit_code !== null) return false;
  const name = offer.destination.slice(offer.destination.lastIndexOf('/') + 1);
  const current = after.worktrees.find(row => row.path === offer.destination);
  return !!current && !!worktree.head && current.head === worktree.head &&
    [worktree, current].every(row => row.path === offer.destination && row.name === name &&
      row.branch === worktreeBranchName(name) && !row.is_current && !row.is_main &&
      !row.detached && !row.locked && !row.prunable);
}

/** The saved-book comparison rejects changed storage and refuses to evict a
 * different draft at the entry limit. Only the plain text joins the new draft. */
export function copyWorktreeDraft(book: DraftBook, { source, destination }: WorktreeDraftOffer) {
  const text = draftAt(book, source)?.text;
  if (!text || !plainWorktreeDraft(book, source, text) || draftAt(book, destination)) return;
  const next = patchDraft(book, destination, { text });
  if (draftAt(next, destination)?.text === text && replaceSavedDraftQueue(book, next, destination)) {
    return { text, next };
  }
}
