// Textarea offsets are UTF-16 code units. Only a picker/chip and an exact
// local copy of its span can create marks. Plain text never creates a link.
import type { PendingAttachment } from './attachments';
import { isContextType } from './localContext';
import { recordingKind, recordingMime, recordingName } from './recordings';

export interface AttachmentMark {
  start: number;
  label: string;
}

type Files = readonly PendingAttachment[];
export interface AttachmentChoice {
  attachment: PendingAttachment;
  label: string;
  position: number;
}

interface Range {
  start: number;
  end: number;
}

export interface MediaChange {
  draft: string;
  source: Files;
  next: PendingAttachment[];
}

export interface MediaEdit {
  value: string;
  attachments: PendingAttachment[];
  replace: Range;
  text: string;
  selection: Range;
}

function filename(file: PendingAttachment): string {
  // Do not introduce paths, markup, line breaks, bidi controls or a second
  // mention in the prompt. Keep the original name on the upload itself.
  const basename = file.name.split(/[\\/]/).pop()?.normalize('NFC') ?? '';
  const label = basename.replace(/[^\p{L}\p{M}\p{N}._-]+/gu, '-').replace(/^-+|-+$/g, '');
  if (!/[\p{L}\p{N}]/u.test(label)) {
    if (file.media_type === 'text/plain') return 'context.txt';
    if (file.media_type === 'text/x-directory-list') return 'folder';
    if (recordingMime(file.media_type)) return recordingName(file.media_type);
    return file.media_type === 'application/pdf' ? 'document.pdf' : 'image.' + file.media_type.slice(6);
  }
  const chars = Array.from(label);
  return chars.length <= 96 ? label : chars.slice(0, 76).join('') + '-' + chars.slice(-18).join('');
}

/** Reserve natural names (including an actual screen-2.png) and all labels
 * already used by a linked span before assigning suffixes to duplicates. */
export function attachmentChoices(files: Files): AttachmentChoice[] {
  const names = files.map(filename);
  const seen = new Set<string>();
  for (const file of files) {
    const label = file.mentions?.[0]?.label;
    if (label) seen.add(label.toLowerCase());
  }
  const reserved = new Set([...seen, ...names.map((name) => name.toLowerCase())]);
  return files.map((attachment, index) => {
    const name = names[index];
    let label = attachment.mentions?.[0]?.label;
    if (!label) {
      label = name;
      if (seen.has(label.toLowerCase())) {
        const dot = name.lastIndexOf('.');
        const stem = dot > 0 ? name.slice(0, dot) : name;
        const ext = dot > 0 ? name.slice(dot) : '';
        let n = 2;
        do {
          label = stem + '-' + n++ + ext;
        } while (reserved.has(label.toLowerCase()));
        reserved.add(label.toLowerCase());
      }
      seen.add(label.toLowerCase());
    }
    return { attachment, label, position: index + 1 };
  });
}

export function matchingAttachments(choices: readonly AttachmentChoice[], query: string): AttachmentChoice[] {
  const q = query.toLowerCase();
  return choices.filter(({ attachment, label }) =>
    label.toLowerCase().includes(q) || attachment.name.toLowerCase().includes(q) ||
    attachment.media_type.toLowerCase().includes(q));
}

function endOf(mark: AttachmentMark): number {
  return mark.start + 1 + mark.label.length;
}

function intact(value: string, mark: AttachmentMark): boolean {
  const end = endOf(mark);
  if (mark.start < 0 || value.slice(mark.start, end) !== '@' + mark.label) return false;
  // A name edited by appending letters or a further extension is plain text.
  // Permit punctuation around a reference in a sentence.
  return !/[\p{L}\p{N}\p{M}_@/\\-]$/u.test(value.slice(Math.max(0, mark.start - 2), mark.start)) &&
    !/^(?:[\p{L}\p{N}\p{M}_@/\\-]|\.[\p{L}\p{N}_])/u.test(value.slice(end, end + 3));
}

export interface CommandArgumentSource {
  draft: string;
  pendingAttachments: Files;
}

/** Preserve UTF-16 offsets while hiding syntax inside live attachment links
 * from the positional parser. Tokens are always read from the original text.
 * Both command matchers supply the trimmed suffix of the original draft. */
export function commandArgumentMask(args: string, source?: CommandArgumentSource): string {
  if (!source?.pendingAttachments.length || !args.includes('@')) return args;
  const { draft, pendingAttachments } = source;
  const offset = draft.trimEnd().length - args.length;
  if (offset < 0 || !draft.startsWith(args, offset)) return args;
  const marks = pendingAttachments.flatMap(file => file.mentions ?? [])
    .filter(mark => Number.isSafeInteger(mark.start) && mark.start >= offset &&
      endOf(mark) <= offset + args.length && intact(draft, mark))
    .sort((a, b) => a.start - b.start);
  if (!marks.length) return args;
  let mask = '';
  let cursor = offset;
  for (const mark of marks) {
    if (mark.start < cursor) return args;
    mask += draft.slice(cursor, mark.start) + 'x'.repeat(endOf(mark) - mark.start);
    cursor = endOf(mark);
  }
  return mask + args.slice(cursor - offset);
}

function withMarks(file: PendingAttachment, mentions: AttachmentMark[]): PendingAttachment {
  if (mentions.length) return { ...file, mentions };
  if (!file.mentions) return file;
  const { mentions: _previous, ...rest } = file;
  return rest;
}

// Undo and prompt history only retain marks. A removed file cannot be
// returned by a text history operation, even if its name is reused.
export type SavedMarks = Map<string, readonly AttachmentMark[]>;

export function saveMarks(files: Files): SavedMarks {
  const saved: SavedMarks = new Map();
  for (const file of files) if (file.mentions?.length) saved.set(file.id, file.mentions);
  return saved;
}

export function restoreMarks(files: Files, value: string, saved: SavedMarks): PendingAttachment[] {
  return files.map((file) => withMarks(file,
    (saved.get(file.id) ?? []).filter((mark) => intact(value, mark))));
}

/** Transfer the original linked spans only. Offsets belong to a textarea,
 * never to the UTF-8 bytes of a serialized prompt. A literal @name in the
 * existing draft cannot inherit an attachment, even if the text matches. */
export function appendAttachmentMarks(files: Files, held: string, draft: string): PendingAttachment[] | undefined {
  if (!held.trim()) return files.some(file => file.mentions?.length) ? undefined : [...files];
  const offset = draft.length - held.length;
  if (offset < 2 || !draft.endsWith('\n\n' + held)) return;
  const used = new Set<number>();
  const result: PendingAttachment[] = [];
  for (const file of files) {
    const marks: AttachmentMark[] = [];
    let previous = 0;
    for (const mark of file.mentions ?? []) {
      // Labels contain no @, so two intact spans can only overlap at
      // the same start. Reject stale, reordered or duplicate spans.
      if (!Number.isSafeInteger(mark.start) || mark.start < previous || used.has(mark.start) ||
          !mark.label || mark.label.includes('@') || !intact(held, mark)) return;
      used.add(mark.start);
      previous = endOf(mark);
      const shifted = { start: mark.start + offset, label: mark.label };
      if (!intact(draft, shifted)) return;
      marks.push(shifted);
    }
    result.push(withMarks(file, marks));
  }
  return result;
}

export function plainAttachments(files: Files): PendingAttachment[] {
  return files.map((file) => withMarks(file, []));
}

// beforeinput supplies a precise selection even when two identical mentions
// are adjacent. Without it, invalidate the entire ambiguous region rather
// than accidentally transferring a link to a manually typed copy.
export function changedRange(
  before: string, after: string, selected?: Range, caret?: number,
): Range {
  const delta = after.length - before.length;
  const matches = (start: number, end: number) => start >= 0 && end >= start && end <= before.length &&
    end + delta >= start && before.slice(0, start) === after.slice(0, start) &&
    before.slice(end) === after.slice(end + delta);
  if (selected && matches(selected.start, selected.end)) return selected;
  if (caret !== undefined && delta !== 0) {
    const start = delta > 0 ? caret - delta : caret;
    const end = caret - delta;
    if (matches(start, end)) return { start, end };
  }
  const limit = Math.min(before.length, after.length);
  let prefix = 0;
  let suffix = 0;
  while (prefix < limit && before[prefix] === after[prefix]) prefix++;
  while (suffix < limit && before[before.length - 1 - suffix] === after[after.length - 1 - suffix]) suffix++;
  return { start: Math.min(prefix, before.length - suffix), end: Math.max(prefix, before.length - suffix) };
}

export function moveAttachmentMarks(
  files: Files, before: string, after: string, range: Range,
): PendingAttachment[] {
  const delta = after.length - before.length;
  return files.map((file) => {
    if (!file.mentions) return file;
    const marks: AttachmentMark[] = [];
    for (const mark of file.mentions) {
      if (!intact(before, mark)) continue;
      if (mark.start < range.end && endOf(mark) > range.start) continue;
      const next = mark.start >= range.end ? { ...mark, start: mark.start + delta } : mark;
      if (intact(after, next)) marks.push(next);
    }
    return withMarks(file, marks);
  });
}

/** A held editor can move a linked reference, but it must not unlink one
 * or bind a manually typed duplicate. Without an exact input range, use
 * the entire ambiguous region, including repeated equal text. */
export function moveHeldMarks(files: Files, before: string, after: string) {
  const moved = before === after ? files : moveAttachmentMarks(files, before, after, changedRange(before, after));
  const seen = new Set<number>();
  for (const [index, file] of moved.entries()) {
    const marks = file.mentions ?? [];
    if (marks.length !== (files[index].mentions?.length ?? 0)) return;
    let previous = 0;
    for (const mark of marks) {
      if (!Number.isSafeInteger(mark.start) || mark.start < previous || seen.has(mark.start) ||
          !mark.label || mark.label.includes('@') || !intact(after, mark)) return;
      seen.add(mark.start);
      previous = endOf(mark);
    }
  }
  return moved;
}

/** Save offsets within a copied selection, never substrings of a mention.
 * File IDs refer only to this live tray. A name on its own is never a link. */
export function selectedAttachmentMarks(value: string, files: Files, selection: Range): SavedMarks {
  const saved: SavedMarks = new Map();
  for (const file of files) {
    const marks = file.mentions?.filter((mark) => selection.start <= mark.start &&
      endOf(mark) <= selection.end && intact(value, mark));
    if (marks?.length) saved.set(file.id, marks.map((m) => ({ ...m, start: m.start - selection.start })));
  }
  return saved;
}

/** Insert the entire copied text in one edit, retaining only whole tokens
 * which still have the original boundaries in the resulting draft. */
export function pasteAttachmentMarks(
  value: string, files: Files, replace: Range, text: string, saved: SavedMarks,
): MediaEdit | null {
  const { start, end } = replace;
  if (start < 0 || end < start || end > value.length || !text) return null;
  const next = value.slice(0, start) + text + value.slice(end);
  let restored = false;
  const moved = moveAttachmentMarks(files, value, next, replace);
  const attachments = moved.map((file) => {
    const marks = saved.get(file.id)?.filter((mark) => intact(text, mark))
      .map((mark) => ({ ...mark, start: mark.start + start }))
      .filter((mark) => intact(next, mark));
    if (!marks?.length) return file;
    restored = true;
    return withMarks(file, [...(file.mentions ?? []), ...marks].sort((a, b) => a.start - b.start));
  });
  const caret = start + text.length;
  return restored ? { value: next, attachments, replace, text, selection: { start: caret, end: caret } } : null;
}

export function insertAttachmentMention(
  value: string, files: Files, id: string, replace: Range,
): MediaEdit | null {
  const choice = attachmentChoices(files).find((item) => item.attachment.id === id);
  const { start, end } = replace;
  if (!choice || start < 0 || end < start || end > value.length) return null;
  const before = value.slice(0, start);
  const after = value.slice(end);
  const left = before && !/\s$/.test(before) ? ' ' : '';
  const right = /^\s/.test(after) ? '' : ' ';
  const text = left + '@' + choice.label + right;
  const caret = start + text.length + (/^[ \t]/.test(after) ? 1 : 0);
  const next = before + text + after;
  const attachments = moveAttachmentMarks(files, value, next, replace).map((file) => {
    if (file.id !== id) return file;
    const marks = [...(file.mentions ?? []), { start: start + left.length, label: choice.label }];
    return withMarks(file, marks.sort((a, b) => a.start - b.start));
  });
  return { value: next, attachments, replace, text, selection: { start: caret, end: caret } };
}

/** Collapse all linked occurrences into a single undoable textarea operation.
 * Keep any selection, including a backward one, around the surviving text. */
export function removeAttachmentMentions(
  value: string, files: Files, id: string, selection: Range,
): MediaEdit | null {
  const target = files.find((file) => file.id === id);
  const ranges = (target?.mentions ?? []).filter((mark) => intact(value, mark)).map((mark) => {
    const end = endOf(mark);
    const separator = value[end] === ' ' && (!mark.start || /\s/.test(value[mark.start - 1]));
    return { start: mark.start, end: end + Number(separator) };
  });
  if (!ranges.length) return null;
  const replace = { start: ranges[0].start, end: ranges[ranges.length - 1].end };
  let cursor = replace.start;
  let text = '';
  const removed = [0];
  for (const range of ranges) {
    text += value.slice(cursor, range.start);
    cursor = range.end;
    removed.push(removed[removed.length - 1] + range.end - range.start);
  }
  function shift(position: number): number {
    let lo = 0;
    let hi = removed.length - 1;
    while (lo < hi) {
      const mid = (lo + hi) >>> 1;
      if (ranges[mid].end <= position) lo = mid + 1;
      else hi = mid;
    }
    return Math.min(ranges[lo]?.start ?? position, position) - removed[lo];
  }
  const after = value.slice(0, replace.start) + text + value.slice(replace.end);
  const attachments = files.filter((file) => file.id !== id).map((file) => {
    if (!file.mentions) return file;
    return withMarks(file, file.mentions.filter((mark) => intact(value, mark))
      .map((mark) => ({ ...mark, start: shift(mark.start) })).filter((mark) => intact(after, mark)));
  });
  return { value: after, attachments, text, replace,
    selection: { start: shift(selection.start), end: shift(selection.end) } };
}

/** Number media in the same mixed order as attachmentInputs. A filename alone
 * cannot identify an image to providers that receive only its media type. */
export function attachmentPrompt(value: string, files: Files, expanded?: string): string {
  // The host appends local text before media, preserving the order within
  // each group. Keep attachment ordinals relative to actual media parts.
  const contexts = files.filter((file) => isContextType(file.media_type)).length;
  let contextIndex = 0;
  let mediaIndex = 0;
  const links = files.flatMap((file) => {
    const kind = file.media_type === 'application/pdf' ? 'PDF' :
      recordingMime(file.media_type) ? recordingKind(file.media_type) : 'image';
    const note = isContextType(file.media_type)
      ? '[local context ' + ++contextIndex + ' of ' + contexts + (file.media_type === 'text/plain' ? ', file]' : ', folder listing]')
      : '[attachment ' + ++mediaIndex + ' of ' + (files.length - contexts) + ', ' + kind + ']';
    return (file.mentions ?? []).filter((mark) => intact(value, mark)).map((mark) => ({ mark, note }));
  });
  if (!links.length) return expanded ?? value;
  if (expanded !== undefined) {
    // Never rewrite command arguments or trust an expanded template to have
    // retained the original textarea offsets.
    const notes = new Set(links.map(({ mark, note }) => '@' + mark.label + ' ' + note));
    return expanded + '\n\nAttachment references\n' + [...notes].join('\n');
  }
  let result = '';
  let cursor = 0;
  for (const { mark, note } of links.sort((a, b) => a.mark.start - b.mark.start)) {
    result += value.slice(cursor, endOf(mark)) + ' ' + note;
    cursor = endOf(mark);
  }
  return result + value.slice(cursor);
}
