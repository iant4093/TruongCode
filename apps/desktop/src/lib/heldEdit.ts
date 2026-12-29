import { moveHeldMarks, saveMarks } from './attachmentMentions';
import type { PendingAttachment } from './attachments';
import { MAX_DRAFT_LENGTH } from './drafts';
import { editedHeldFiles, originalHeldTray } from './parkedAttachments';
import { canHoldQuotes, isHeldQuote } from './parkedQuotes';
import { ordinaryDraft } from './queueDraft';
import { keepRejectedDraft, type UnsentMessage } from './sendRecovery';

interface Selection {
  start: number;
  end: number;
  direction: 'forward' | 'backward' | 'none';
  top: number;
}

export interface HeldEdit extends Selection {
  value: string;
  revision: number;
  error?: string;
}

export interface HeldEditor {
  edits: HeldEdits;
  available: boolean;
  act(row: UnsentMessage, origin: HTMLElement, action: 'open' | 'cancel' | 'save',
    edit?: HeldEdit, revision?: number): Promise<boolean>;
}

function ordinary(text: string) {
  return !text || (text.length <= MAX_DRAFT_LENGTH && !/^[\s\p{Cc}\p{Cf}]*[!/]/u.test(text) && ordinaryDraft(text));
}

export function editableHold(row: UnsentMessage) {
  return !!row.activeSessionId && !!row.sessionCreatedAt && originalHeldTray(row) &&
    (!row.quotes.length || (canHoldQuotes(row.quotes) && row.quotes.every(isHeldQuote))) &&
    keepRejectedDraft(row) && ordinary(row.draft);
}

// Key by the immutable record, not text, sequence, tab or filename. The
// weak, in-memory draft expires with its hold. It confers no send authority.
export class HeldEdits {
  private readonly edits = new WeakMap<UnsentMessage, {
    edit: HeldEdit;
    checked: string;
    files: readonly PendingAttachment[];
  }>();

  current(row: UnsentMessage) {
    return this.edits.get(row)?.edit;
  }

  open(row: UnsentMessage) {
    if (this.current(row) || !editableHold(row) || !moveHeldMarks(row.pendingAttachments, row.draft, row.draft)) return false;
    const end = row.draft.length;
    const edit: HeldEdit = { value: row.draft, start: end, end, direction: 'none', top: 0, revision: 0 };
    this.edits.set(row, { edit, checked: row.draft, files: row.pendingAttachments });
    return true;
  }

  remember(row: UnsentMessage, edit: HeldEdit, value: string, selection: Selection) {
    const state = this.edits.get(row);
    if (!state || state.edit !== edit || value.length > MAX_DRAFT_LENGTH) return false;
    Object.assign(edit, selection);
    if (value === edit.value) return true;
    // Keep the last intact spans while the user repairs an invalid change.
    // Manual copies never inherit an offset by name or by proximity.
    const moved = value === row.draft ? row.pendingAttachments : moveHeldMarks(state.files, state.checked, value);
    if (moved) {
      state.checked = value;
      state.files = moved;
    }
    edit.value = value;
    edit.revision++;
    edit.error = !moved ? 'Keep the linked attachment names intact. Restore the message to change its links.'
      : !ordinary(value) ? 'Use ordinary text here. Commands and protected text cannot be saved.' : undefined;
    return true;
  }

  replacement(row: UnsentMessage, edit: HeldEdit, revision: number) {
    const state = this.edits.get(row);
    if (!state || state.edit !== edit || revision !== edit.revision || edit.error ||
        edit.value !== state.checked || !editableHold(row) || !ordinary(edit.value)) return;
    const pendingAttachments = editedHeldFiles(row, edit.value, saveMarks(state.files));
    if (!pendingAttachments) return;
    const next = Object.freeze({ ...row, draft: edit.value, pendingAttachments });
    return keepRejectedDraft(next) ? next : undefined;
  }

  close(row: UnsentMessage, edit: HeldEdit, revision: number) {
    if (this.current(row) !== edit || edit.revision !== revision) return false;
    return this.edits.delete(row);
  }
}
