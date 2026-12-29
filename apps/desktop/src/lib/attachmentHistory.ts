// Only the live editor owns this history. Files share their validated,
// immutable payloads with the attachment tray. Never persist them in draft
// text or use a filename, a label or a matching string to look one up.
import { MAX_ATTACHMENT_COUNT, MAX_TOTAL_ATTACHMENT_BYTES, type PendingAttachment } from './attachments';
import { isPrivatePrefix, isPrivateCommand } from './secretCommands';
import { plainDraftPosition, type DraftPosition } from './composerUndo';
import { contextError, MAX_CONTEXT_BYTES } from './localContext';

type Files = readonly PendingAttachment[];
export interface MediaSelection {
  start: number;
  end: number;
  direction: 'none' | 'forward' | 'backward';
}
interface Position {
  text: string;
  files: Files;
  selection?: MediaSelection;
}
type Kind = 'native' | 'card' | 'typing' | 'path' | 'fallback' | 'paste' | 'review';
interface Step { before: Position; after: Position; kind: Kind; split?: symbol }
const STEPS = 64;
const TEXT_UNITS = 256 * 1024;
/** Includes the before and after text of the newest programmatic edit. */
export const PASTE_HISTORY_UNITS = MAX_CONTEXT_BYTES + TEXT_UNITS;

function valid(position: Position, maxUnits = TEXT_UNITS) {
  return position.text.length <= maxUnits &&
    !isPrivatePrefix(position.text) && !isPrivateCommand(position.text) &&
    position.files.length <= MAX_ATTACHMENT_COUNT &&
    position.files.reduce((n, file) => n + file.size, 0) <= MAX_TOTAL_ATTACHMENT_BYTES;
}

function linkedAddition(before: Position, after: Position) {
  const file = after.files.at(-1);
  const caret = before.selection;
  if (file?.media_type !== 'text/plain' || file.pasted || file.size > 64 * 1024 || contextError(file, false) ||
      file.mentions?.length !== 1 || !caret || caret.start !== caret.end) return false;
  const { start, label } = file.mentions[0];
  if (!label || start < 0 || start >= caret.start || caret.start > before.text.length ||
      !/^@\S+$/.test(before.text.slice(start, caret.start)) ||
      after.text !== before.text.slice(0, start) + '@' + label + ' ' + before.text.slice(caret.start)) return false;
  // Moving earlier marks is allowed, replacing the files themselves is not.
  return before.files.every((prior, i) => {
    const next = after.files[i];
    return prior.id !== file.id && prior.id === next.id && prior.name === next.name &&
      prior.media_type === next.media_type && prior.size === next.size && prior.data === next.data;
  });
}

export class AttachmentHistory {
  private steps: Step[] = [];
  private cursor = 0;
  private expected?: Position;
  private crossedPath?: number;
  private localTyping?: { step: Step; at: number; type: string };

  clear() {
    this.steps = [];
    this.localTyping = undefined;
    this.cursor = 0;
    this.expected = undefined;
    this.crossedPath = undefined;
  }

  // Every controlled edit reports its next array. A new owner, send, file
  // picker, history recall or draft replacement starts a fresh sequence.
  check(text: string, files: Files) {
    if (this.expected && (text !== this.expected.text || files !== this.expected.files)) this.clear();
  }

  // After editing another field, a WebView undo can replay both controls.
  // Limit local fallback to the same safe, plain draft edits as tab recall.
  recordTyping(before: DraftPosition, after: DraftPosition, files: Files, type: string, time: number) {
    if (files.length || !after.text || before.text === after.text || !plainDraftPosition(before) || !plainDraftPosition(after) ||
        !['insertText', 'insertLineBreak', 'deleteContentBackward', 'deleteContentForward'].includes(type)) {
      this.clear();
      return;
    }
    this.check(before.text, files);
    const prior = this.localTyping;
    const { text: oldText, ...from } = before;
    let start: Position = { text: oldText, selection: from, files };
    if (prior && this.steps.at(-1) === prior.step && prior.step.after === this.expected &&
        type === prior.type && type !== 'insertLineBreak' && time >= prior.at && time - prior.at < 1200 &&
        before.start === before.end && prior.step.after.selection?.start === before.start &&
        prior.step.after.selection.end === before.end && !/\s/.test(after.text.slice(before.start, after.start))) {
      start = prior.step.before;
      this.steps.pop();
      this.cursor--;
      this.expected = start;
    }
    const { text, ...selection } = after;
    const end = { text, selection, files };
    this.record(start, end, 'fallback');
    const step = this.steps.at(-1);
    if (step?.after === end) this.localTyping = { step, at: time, type };
  }

  record(before: Position, after: Position, kind: Kind) {
    this.localTyping = undefined;
    this.crossedPath = undefined;
    this.check(before.text, before.files);
    if (!this.expected && kind === 'typing') return;
    // Reversible additions append exactly one paste or one reviewed file.
    // A picker, another owner or a replacement tray starts fresh.
    const last = after.files.at(-1);
    const appended = before.files.length + 1 === after.files.length &&
      (kind === 'review' ? linkedAddition(before, after) :
        kind === 'paste' && before.text === after.text && last?.media_type === 'text/plain' &&
        last.pasted && last.size <= MAX_CONTEXT_BYTES && before.files.every((file, i) =>
          file === after.files[i] && file.id !== last.id));
    const maxUnits = kind === 'paste' || kind === 'review' ? PASTE_HISTORY_UNITS : TEXT_UNITS;
    if (!valid(before, maxUnits) || !valid(after, maxUnits) ||
        !appended && after.files.some((file) => !before.files.some((prior) =>
          prior.id === file.id && prior.data === file.data))) {
      this.clear();
      return;
    }
    this.steps.length = this.cursor;
    this.steps.push({ before, after, kind });
    let units = 0;
    let textBytes = 0;
    const seen = new Set<string>();
    for (let i = this.steps.length - 1; i >= 0; i--) {
      const step = this.steps[i];
      units += step.before.text.length + step.after.text.length;
      // Undo must never turn repeated clipboard or workspace additions into a
      // second, unbounded file cache.
      for (const files of [step.before.files, step.after.files]) {
        for (const file of files) {
          if (file.media_type !== 'text/plain' || seen.has(file.id)) continue;
          seen.add(file.id);
          textBytes += file.size;
        }
      }
      if (units > maxUnits || textBytes > MAX_CONTEXT_BYTES || this.steps.length - i > STEPS) {
        this.steps.splice(0, i + 1);
        break;
      }
    }
    this.cursor = this.steps.length;
    this.expected = this.cursor ? after : undefined;
  }

  available(text: string, files: Files, redo: boolean) {
    return !!this.expected && this.expected.text === text && this.expected.files === files &&
      (this.hasCard(redo) || this.hasSplit(redo));
  }

  /** Card-only and bounded programmatic edits have no native undo entry. */
  hasCard(redo: boolean) {
    const kind = this.steps[redo ? this.cursor : this.cursor - 1]?.kind;
    return kind === 'card' || kind === 'paste' || kind === 'review' || kind === 'fallback';
  }

  /** Read only the newest, unreplayed native edit of this exact live draft.
   * A targeted reversal must never add, remove or reorder staged files. */
  lastNative(text: string, files: Files) {
    const step = this.steps.at(-1);
    if (this.cursor !== this.steps.length || step?.kind !== 'native' || this.expected !== step.after ||
        step.after.files !== files || step.after.text !== text || step.before.files.length !== files.length ||
        step.before.files.some((file, index) => file.id !== files[index].id || file.data !== files[index].data)) return;
    return step.before;
  }

  // WebKit can emit several beforeinput events, then a single final
  // string for the entire undo. Only split a group when we observed the
  // browser cross an exact, still-owned path edit. Never keep the extra
  // native strings or scan across a card removal or another media edit.
  observeUndo(text: string) {
    if (!this.expected || text === this.expected.text) {
      this.crossedPath = undefined;
      return;
    }
    for (let i = this.cursor - 1; i >= 0; i--) {
      const step = this.steps[i];
      if (step.kind !== 'path' && step.kind !== 'typing') break;
      if (step.kind === 'path' && (step.before.text === text || step.after.text === text)) {
        this.crossedPath = i;
      }
    }
  }

  tracksPath() {
    return this.steps.some((step) => step.kind === 'path');
  }

  /** Only the same editor's contiguous path and typing steps can belong
   * to a native group. Don't cross a card, a media edit or a prior split. */
  nativePath(text: string, files: Files, redo: boolean) {
    if (!this.expected || this.expected.text !== text || this.expected.files !== files) return false;
    // Resolve the next step in the requested direction, then find the
    // path it follows. Redoing a suffix belongs to the same path too.
    for (let i = redo ? this.cursor : this.cursor - 1; i >= 0 && i < this.steps.length; i--) {
      const step = this.steps[i];
      if (step.split) return false;
      if (step.kind === 'path') return true;
      if (step.kind !== 'typing') return false;
    }
    return false;
  }

  hasSplit(redo: boolean) {
    return !!this.steps[redo ? this.cursor : this.cursor - 1]?.split;
  }

  private splitGroup(start: number) {
    let typing: symbol | undefined;
    for (let i = start; i < this.cursor; i++) {
      const step = this.steps[i];
      if (step.kind === 'path') typing = undefined;
      else typing ??= Symbol();
      step.split = typing ?? Symbol();
    }
  }

  /** Follow the browser's actual inputType and resulting string. The browser
   * may group ordinary keystrokes, but never skip past a media edit to find a
   * matching filename. If history diverged only the native text survives. */
  replay(text: string, files: Files, redo: boolean, nativeText?: string) {
    this.localTyping = undefined;
    this.check(text, files);
    const crossed = this.crossedPath;
    this.crossedPath = undefined;
    if (!this.expected) return;
    let index = redo ? this.cursor : this.cursor - 1;
    if (!redo && nativeText !== undefined && crossed !== undefined && crossed <= index &&
        nativeText !== this.steps[index].before.text) this.splitGroup(crossed);
    const split = this.steps[index]?.split;
    if (split) {
      const direction = redo ? 1 : -1;
      while (this.steps[index + direction]?.split === split) index += direction;
    } else if (this.hasCard(redo) !== (nativeText === undefined)) return;
    const typing = this.steps[index]?.kind === 'typing';
    while (index >= 0 && index < this.steps.length) {
      const step = this.steps[index];
      const target = redo ? step.after : step.before;
      if (typing && step.kind !== 'typing') break;
      if (split || ((step.kind === 'paste' || step.kind === 'review' || step.kind === 'fallback') && nativeText === undefined) ||
          target.text === (nativeText ?? text)) {
        this.cursor = redo ? index + 1 : index;
        const after = { ...target, files: [...target.files] };
        this.expected = after;
        return after;
      }
      if (!typing) break;
      index += redo ? 1 : -1;
    }
    this.clear();
  }
}
