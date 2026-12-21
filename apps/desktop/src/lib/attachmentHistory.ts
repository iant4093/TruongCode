// Only the live editor owns this history. Files share their validated,
// immutable payloads with the attachment tray. Never persist them in draft
// text or use a filename, a label or a matching string to look one up.
import { MAX_ATTACHMENT_COUNT, MAX_TOTAL_ATTACHMENT_BYTES, type PendingAttachment } from './attachments';
import { isPrivatePrefix, isPrivateCommand } from './secretCommands';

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
type Kind = 'native' | 'card' | 'typing';
interface Step { before: Position; after: Position; kind: Kind }
const STEPS = 64;
const TEXT_UNITS = 256 * 1024;

function valid(position: Position) {
  return position.text.length <= TEXT_UNITS &&
    !isPrivatePrefix(position.text) && !isPrivateCommand(position.text) &&
    position.files.length <= MAX_ATTACHMENT_COUNT &&
    position.files.reduce((n, file) => n + file.size, 0) <= MAX_TOTAL_ATTACHMENT_BYTES;
}

export class AttachmentHistory {
  private steps: Step[] = [];
  private cursor = 0;
  private expected?: Position;

  clear() {
    this.steps = [];
    this.cursor = 0;
    this.expected = undefined;
  }

  // Every controlled edit reports its next array. A new owner, send, file
  // picker, history recall or draft replacement starts a fresh sequence.
  check(text: string, files: Files) {
    if (this.expected && (text !== this.expected.text || files !== this.expected.files)) this.clear();
  }

  record(before: Position, after: Position, kind: Kind) {
    this.check(before.text, before.files);
    if (!this.expected && kind === 'typing') return;
    if (!valid(before) || !valid(after) ||
        after.files.some((file) => !before.files.some((prior) =>
          prior.id === file.id && prior.data === file.data))) {
      this.clear();
      return;
    }
    this.steps.length = this.cursor;
    this.steps.push({ before, after, kind });
    let units = 0;
    for (let i = this.steps.length - 1; i >= 0; i--) {
      units += this.steps[i].before.text.length + this.steps[i].after.text.length;
      if (units > TEXT_UNITS || this.steps.length - i > STEPS) {
        this.steps.splice(0, i + 1);
        break;
      }
    }
    this.cursor = this.steps.length;
    this.expected = this.cursor ? after : undefined;
  }

  /** A removed card without a linked token produces no native text edit. */
  hasCard(redo: boolean) {
    return this.steps[redo ? this.cursor : this.cursor - 1]?.kind === 'card';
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

  /** Follow the browser's actual inputType and resulting string. The browser
   * may group ordinary keystrokes, but never skip past a media edit to find a
   * matching filename. If history diverged only the native text survives. */
  replay(text: string, files: Files, redo: boolean, nativeText?: string) {
    this.check(text, files);
    const card = nativeText === undefined;
    if (!this.expected || this.hasCard(redo) !== card) return;
    let index = redo ? this.cursor : this.cursor - 1;
    const typing = this.steps[index]?.kind === 'typing';
    while (index >= 0 && index < this.steps.length) {
      const step = this.steps[index];
      const target = redo ? step.after : step.before;
      if (typing && step.kind !== 'typing') break;
      if (target.text === (nativeText ?? text)) {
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
