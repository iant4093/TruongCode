import { moveAttachmentMarks, type MediaEdit } from './attachmentMentions';
import type { PendingAttachment } from './attachments';
import { applyMention } from './composer';
import { validTabPath } from './fileTabs';

export interface FileMentionTarget {
  card: HTMLElement;
  current(): boolean;
  insert(): void;
}

export type PrepareFileMention = (
  source: 'files' | 'review', workspace: string, path: string,
) => FileMentionTarget | null;

export function mentionablePath(path: string): boolean {
  // Keep the exact @ completion spelling. Reject aliases, URI syntax,
  // invisible separators and paths that would need normalization first.
  return validTabPath(path) && !/[:\p{Cc}\p{Cf}\p{Zl}\p{Zp}\p{Default_Ignorable_Code_Point}]/u.test(path) &&
    path.split('/').every((part) => part === part.trim() && !part.endsWith('.'));
}

// Insert at the moving end of the selection. Dropping a path must never
// delete selected prose, split a surrogate pair, or unlink an attachment.
export function fileMentionEdit(
  value: string, at: number, path: string, files: readonly PendingAttachment[],
): MediaEdit | null {
  if (!mentionablePath(path) || !Number.isInteger(at) || at < 0 || at > value.length ||
      (at > 0 && at < value.length && /[\uD800-\uDBFF]/.test(value[at - 1]!) && /[\uDC00-\uDFFF]/.test(value[at]!)) ||
      files.some((file) => file.mentions?.some(({ start, label }) => start < at && at <= start + label.length))) return null;
  const replace = { start: at, end: at };
  const separator = at && !/\s/.test(value[at - 1]!) ? ' ' : '';
  const text = separator + applyMention('', { start: 0, end: 0 }, path).value;
  const next = value.slice(0, at) + text + value.slice(at);
  const caret = at + text.length;
  return {
    value: next, text, replace, selection: { start: caret, end: caret },
    attachments: moveAttachmentMarks(files, value, next, replace),
  };
}

export function firstFileIndices(files: ReadonlyArray<{ path: string }>): Map<string, number> {
  const indices = new Map<string, number>();
  files.forEach(({ path }, index) => { if (!indices.has(path)) indices.set(path, index); });
  return indices;
}
