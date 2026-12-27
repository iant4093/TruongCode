import type { SessionDto } from '../contract';
import { MAX_ATTACHMENT_COUNT, imageAltText } from './attachments';
import { savedTurnRequest, type TurnView } from './ledger';
import { isPrompt, type PromptRow } from './messageNav';
import { recordingLabel } from './recordings';
import { matchesRequestMedia } from './requestDraft';
import { visibleWorkspacePath } from './visiblePath';

export interface AttachmentPrompt extends PromptRow {
  count: number;
}

function primary(chat: SessionDto, workspace: string) {
  return !!workspace && !!chat.id && chat.parent_id === null && Number.isSafeInteger(chat.created_at);
}

/** Only the visible basenames. Never index prompt text, local context,
 * file contents, tool output, or destinations parsed from Markdown. */
function attachmentPrompt(turn: TurnView, session: string, workspace: string, number: number) {
  const request = turn.request;
  const files = request?.attachments ?? request?.images;
  if (!request || !files?.length || files.length > MAX_ATTACHMENT_COUNT ||
      !savedTurnRequest(turn, session)) return;
  const names: string[] = [];
  for (const [index, file] of files.entries()) {
    if (!matchesRequestMedia(request, session, index)) continue;
    const name = 'kind' in file ? file.name : imageAltText(file.name);
    if (!name || name.length > 240 || /[\\/:%?#<>\p{Cf}\p{Cs}\p{Zl}\p{Zp}]/u.test(name) ||
        !visibleWorkspacePath(workspace, name)) continue;
    const kind = !('kind' in file) ? 'Image' : file.kind === 'recording' ? recordingLabel(file.media_type) : 'PDF';
    names.push(name === 'Attached image' && kind === 'Image' ? name : kind + ' ' + name.replace(/\s+/g, ' '));
  }
  if (names.length) return {
    turnId: turn.id, number, createdAt: request.createdAt, count: names.length, label: names.join(' · '),
  };
}

/** Retain one bounded line per prompt, with the same numbers as the main list. */
export function attachmentPrompts(
  turns: readonly TurnView[], chat: SessionDto, workspace: string,
): AttachmentPrompt[] {
  if (!primary(chat, workspace)) return [];
  const rows: AttachmentPrompt[] = [];
  let number = 0;
  for (const turn of turns) {
    if (!isPrompt(turn)) continue;
    const row = attachmentPrompt(turn, chat.id, workspace, ++number);
    if (row) rows.push(row);
  }
  return rows;
}

export function currentAttachmentPrompt(
  row: AttachmentPrompt, turns: readonly TurnView[], chat: SessionDto, workspace: string,
): boolean {
  if (!primary(chat, workspace)) return false;
  let number = 0;
  for (const turn of turns) {
    if (!isPrompt(turn)) continue;
    if (++number !== row.number) continue;
    if (turn.id !== row.turnId || turn.request.createdAt !== row.createdAt) return false;
    const current = attachmentPrompt(turn, chat.id, workspace, number);
    return !!current && current.label === row.label && current.count === row.count;
  }
  return false;
}
