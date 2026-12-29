import { MAX_DRAFT_LENGTH } from './drafts';
import { PASTE_HISTORY_UNITS } from './attachmentHistory';
import { MAX_CONTEXT_BYTES } from './localContext';
import {
  pasteAttachmentMarks, selectedAttachmentMarks, type SavedMarks,
} from './attachmentMentions';
import {
  clipboardAttachmentFiles, isImageFile, isPdfFile, stageLocalContext, type AttachmentStageResult, type PendingAttachment,
} from './attachments';
import { isPrivateCommand, isPrivatePrefix } from './secretCommands';

type Files = readonly PendingAttachment[];
interface Selection { start: number; end: number }

const LONG_BYTES = 16 * 1024;
const LONG_LINES = 200;
const encoder = new TextEncoder();

export function longDraft(text: string): { lines: number; bytes: number } | null {
  if (text.length < LONG_LINES) return null;
  let lines = 1;
  for (let i = text.indexOf('\n'); i >= 0; i = text.indexOf('\n', i + 1)) lines++;
  // Even 3 bytes per UTF-16 unit cannot reach the byte limit here.
  if (lines <= LONG_LINES && text.length * 3 <= LONG_BYTES) return null;
  const bytes = encoder.encode(text).length;
  return bytes > LONG_BYTES || lines > LONG_LINES ? { lines, bytes } : null;
}

/** Office provides an image rendition alongside RTF + plain text.
 * Prefer the actual selected text without ever inspecting RTF or HTML.
 * Ordinary file pastes keep their previous media-first behavior. */
export function composerClipboard(transfer: DataTransfer, nativeField = false) {
  const files = clipboardAttachmentFiles(transfer, true);
  const types = Array.from(transfer?.types ?? []);
  const rich = types.some((type) => /^(?:text|application)\/rtf$/i.test(type));
  // A plain selection can also be exposed as a single text-file rendition.
  // Without an explicit file item or file-list hint, leave that ambiguous
  // representation to native paste. Never inspect a secondary path or URI.
  const only = files.length === 1 ? files[0] : undefined;
  if (!rich && only && !isImageFile(only) && !isPdfFile(only) &&
      types.includes('Files') && types.includes('text/plain') && !types.includes('text/uri-list') &&
      !Array.from(transfer.items ?? []).some(item => item.kind === 'file')) {
    return { files: [], text: '' };
  }
  if ((!rich && files.length) || (nativeField && !types.includes('text/plain'))) return { files, text: '' };
  try {
    const text = transfer.getData('text/plain');
    if (text) return { files: [], text };
  } catch {
    // Unavailable or permission-limited clipboard.
  }
  return { files, text: '' };
}

/** Textareas use LF even on Windows. Only normalize when converting to
 * inline text. The in-memory file retains the exact clipboard data. */
export function inlineText(text: string) {
  return text.replace(/\r\n?/g, '\n');
}

/** Paste as plain text must stay inline, exact and reversible. Ordinary
 * Paste can instead offer a large selection as a separate reviewed file. */
export function plainPasteError(value: string, range: Selection, text: string): string | null {
  const limit = 512 * 1024;
  if (text.length > limit || encoder.encode(text).length > limit) {
    return 'Plain text is limited to 512 KiB. Use Paste to add a larger block as a file.';
  }
  const added = inlineText(text);
  const length = value.length - (range.end - range.start) + added.length;
  if (value.length + length > PASTE_HISTORY_UNITS) {
    return 'This edit is too large to undo. Select more of the draft or paste a smaller block.';
  }
  if (length > MAX_CONTEXT_BYTES || encoder.encode(value.slice(0, range.start) + added + value.slice(range.end)).length > MAX_CONTEXT_BYTES) {
    return 'The resulting draft would exceed 1 MiB. Select more of the draft or paste a smaller block.';
  }
  return null;
}

export function pasteAsContext(value: string, range: Selection, text: string): boolean {
  if (text.length > MAX_CONTEXT_BYTES) return true;
  const added = inlineText(text);
  const nextLength = value.length - (range.end - range.start) + added.length;
  // Keep ordinary pastes and any prompt that fits the normal draft/queue
  // limits editable at its exact caret, including during a running turn.
  return nextLength > MAX_DRAFT_LENGTH && !!longDraft(added);
}

export function pastedContext(files: Files, data: string, makeId: () => string): AttachmentStageResult {
  const names = new Set(files.map((file) => file.name.toLowerCase()));
  let n = 1;
  while (names.has('pasted-text-' + n + '.txt')) n++;
  const name = 'pasted-text-' + n + '.txt';
  const size = data.length > MAX_CONTEXT_BYTES ? data.length : encoder.encode(data).length;
  const result = stageLocalContext(files, { media_type: 'text/plain', name, data, size }, false, makeId);
  const added = result.attachments[files.length];
  if (added?.media_type === 'text/plain') added.pasted = true;
  return result;
}

// A browser that strips the custom MIME type simply pastes ordinary text.
// Keep neither paths nor attachment bytes on the clipboard. A matching
// string, HTML markup, or label is never evidence of a local reference.
const CLIPBOARD_TYPE = 'application/x-truongcode-mentions';
export interface LocalCopy {
  token: string;
  text: string;
  marks: SavedMarks;
}

export function copyLinkedText(value: string, range: Selection, files: Files, transfer: DataTransfer) {
  if (range.end <= range.start || range.end - range.start > MAX_DRAFT_LENGTH ||
      isPrivateCommand(value) || isPrivatePrefix(value)) return null;
  const marks = selectedAttachmentMarks(value, files, range);
  if (!marks.size) return null;
  const text = value.slice(range.start, range.end);
  if (isPrivateCommand(text) || isPrivatePrefix(text)) return null;
  try {
    const token = crypto.randomUUID();
    transfer.setData('text/plain', text);
    transfer.setData(CLIPBOARD_TYPE, token);
    return { token, text, marks };
  } catch {
    return null;
  }
}

export function pasteLinkedText(
  copy: LocalCopy | null, transfer: DataTransfer | null, text: string, value: string, range: Selection, files: Files,
) {
  if (!copy || !transfer) return null;
  try {
    if (transfer.getData(CLIPBOARD_TYPE) !== copy.token || inlineText(text) !== copy.text) return null;
  } catch {
    return null;
  }
  return pasteAttachmentMarks(value, files, range, copy.text, copy.marks);
}
