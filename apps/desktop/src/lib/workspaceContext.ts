import type { ReadLocalContext, WorkspaceContextPreview, WorkspaceContextTarget } from '../contract';
import { pasteAttachmentMarks } from './attachmentMentions';
import type { PendingAttachment } from './attachments';
import { applyMention } from './composer';
import { contextError, MAX_CONTEXT_BYTES } from './localContext';
import type { AttachmentRead } from './sendRecovery';

export interface WorkspaceContextRead extends AttachmentRead {
  /** False during a native Read confirmation, even when the draft is current. */
  ready(): boolean;
}

export const CONTEXT_CHANGED = 'The file or chat changed. Review it again.';
const errors = [
  CONTEXT_CHANGED,
  'Choose a visible workspace text file.',
  'Read denied or canceled. No text was attached.',
  'Choose up to 200 lines and 16 KiB from a file up to 1 MiB.',
  'Choose a file up to 64 KiB or specify a line range.',
  'These lines are outside the file. Check the range.',
  'This selection contains protected or unsupported text.',
];

export function workspaceContextError(reason: unknown) {
  return errors.find(message => message === reason) ?? 'Could not review this file. Try again.';
}

/** Only blank means whole file. Reject partial or ambiguous ranges instead
 * of silently dropping a suffix and exposing more text than was requested. */
export function validWorkspaceLines(spec: string) {
  const match = /^([1-9]\d{0,6})(?:-([1-9]\d{0,6}|))?$/.exec(spec);
  if (!match || Number(match[1]) > MAX_CONTEXT_BYTES) return false;
  if (!match[2]) return true;
  const span = Number(match[2]) - Number(match[1]);
  return span > 0 && span < 200 && Number(match[2]) <= MAX_CONTEXT_BYTES;
}

export function workspaceMention(raw: string) {
  const hash = raw.indexOf('#');
  if (hash < 0) return { token: raw, lines: null };
  const lines = raw.slice(hash + 1);
  return hash > 0 && validWorkspaceLines(lines) ? { token: raw.slice(0, hash), lines } : null;
}

export function workspaceMentionLabel(path: string, lines: string | null) {
  return lines ? path + '#' + lines : path;
}

export function validContextTicket(ticket: unknown): ticket is string {
  return typeof ticket === 'string' && /^[\da-f]{8}-(?:[\da-f]{4})-4[\da-f]{3}-[89ab][\da-f]{3}-[\da-f]{12}$/.test(ticket);
}

function contextFile(file: ReadLocalContext, lines: string | null) {
  const cap = lines ? 16 * 1024 : 64 * 1024;
  return !!file && typeof file.data === 'string' && file.data.length <= cap && file.size <= cap &&
    !contextError(file, false) && !Object.keys(file).some(key => !['name', 'size', 'media_type', 'data'].includes(key)) &&
    !/[\u061c\u200b-\u200f\u2028-\u202e\u2066-\u2069\ufeff]/u.test(file.data);
}

export function matchesWorkspacePreview(target: WorkspaceContextTarget, result: WorkspaceContextPreview) {
  const { lines, path } = target;
  if (!result || !validContextTicket(result.ticket) || result.path !== path || result.lines !== lines ||
      !contextFile(result.file, lines) || (lines !== null && !validWorkspaceLines(lines))) return false;
  const name = workspaceMentionLabel(path.split('/').at(-1)!, lines);
  if (result.file.name !== [...name].slice(0, 200).join('')) return false;
  if (!lines) return true;
  const [first, last = first] = lines.split('-');
  const rows = result.file.data.split('\n', 202);
  if (rows.pop() !== '' || !rows.length || rows.length > 200 || result.file.data.includes('\r') ||
      (last && rows.length !== Number(last) - Number(first) + 1)) return false;
  return rows.every((row, index) => row.startsWith((Number(first) + index) + ': '));
}

export function matchesWorkspaceAttachment({ file, lines }: WorkspaceContextPreview, result: ReadLocalContext) {
  return contextFile(result, lines) && file.name === result.name && file.size === result.size && file.data === result.data;
}

/** Keep the same literal spelling as Enter and mark exactly that token.
 * All earlier attachment links still move with the existing edit rules. */
export function workspaceContextEdit(
  value: string, trigger: { start: number; end: number }, files: PendingAttachment[], label: string,
) {
  const file = files.at(-1);
  if (!file || file.media_type !== 'text/plain') return null;
  const text = applyMention('', { start: 0, end: 0 }, label).value;
  return pasteAttachmentMarks(value, files, trigger, text, new Map([[file.id, [{ start: 0, label }]]]));
}
