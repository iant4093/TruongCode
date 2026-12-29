import { MAX_DRAFT_ENTRIES } from './drafts';

export interface UndoOwner {
  workspace: string;
  chat: string;
  created: number;
  tab: string;
  agent: string;
  mode: string;
  model: string;
  effort: string | null;
  access: string;
}

export interface DraftPosition {
  text: string;
  start: number;
  end: number;
  direction: 'forward' | 'backward' | 'none';
}

export interface DraftEditing {
  observe(before: DraftPosition, after: DraftPosition, type: string, time: number): void;
  available(redo: boolean): boolean;
  restore(redo: boolean): DraftPosition | undefined;
  forget(): void;
}

interface Step {
  before: DraftPosition;
  after: DraftPosition;
  type: string;
  time: number;
  editor: number;
  bytes: number;
}

interface History {
  owner: UndoOwner;
  undo: Step[];
  redo: Step[];
  emptyEditor?: number;
}

const LIMIT = 64 * 1024;
const STEPS = 32;
const encoder = new TextEncoder();

function charge(text: string) {
  // Account for both the storage form and the encoded size. Count both
  // endpoints of each edit even where neighboring steps share a string.
  return Math.max(2 * text.length, encoder.encode(text).length);
}

export function plainDraftPosition({ text, start, end }: DraftPosition) {
  return text.length <= LIMIT / 2 && Number.isSafeInteger(start) && Number.isSafeInteger(end) &&
    start >= 0 && end >= start && end <= text.length &&
    !/^[\t\p{Zs}]*[/!]|[@\p{Cf}\p{Cs}\ufffd\u0000-\u0008\u000b-\u001f\u007f-\u009f]/mu.test(text) &&
    !/secret|password|passwd|passphrase|authorization|bearer |api[ _-]?key|private.key|credential|cookie|(?:access|auth|session)[ _-]?token|token\s*[:=]/i.test(text) &&
    !/(?:^|[^\w])(?:sk[-_]|gh[pousr]_|github_pat_|xox[baprs]-|AIza|AKIA|ASIA|gsk_|xai-|fw_)|[a-z0-9+/]{32}/i.test(text);
}

function same(a: UndoOwner, b: UndoOwner) {
  return a.workspace === b.workspace && a.chat === b.chat && a.created === b.created && a.tab === b.tab &&
    a.agent === b.agent && a.mode === b.mode && a.model === b.model && a.effort === b.effort && a.access === b.access;
}

function current(history: History) {
  return history.undo.at(-1)?.after.text ?? history.redo.at(-1)?.before.text;
}

function step(before: DraftPosition, after: DraftPosition, type: string, time: number, editor: number): Step {
  return { before, after, type, time, editor, bytes: charge(before.text) + charge(after.text) };
}

/** Chromium may undo just the last letter of an observed word. Split it
 * only if the browser stopped inside that exact insertion, preserving
 * everything outside the original selection. */
function splitInsertion(item: Step, position: DraftPosition) {
  const { before, after, type, time, editor } = item;
  if (type !== 'insertText' || position.start !== position.end ||
      position.start <= before.start || position.start >= after.start ||
      position.text !== after.text.slice(0, position.start) + after.text.slice(after.start)) return;
  return [step(before, position, type, time, editor), step(position, after, type, time, editor)] as const;
}

/** Mirror plain edits only for when the keyed native editor no longer exists.
 * The browser keeps control until reaching an edit from a retired editor.
 * No storage, DOM references, application snapshots or command callbacks. */
export class ComposerUndo {
  private histories = new Map<string, History>();

  clear() {
    this.histories.clear();
  }

  forget(chat: string) {
    this.histories.delete(chat);
  }

  retain(keep: (owner: UndoOwner, text: string) => boolean) {
    for (const [chat, history] of this.histories) {
      const text = current(history);
      if (text === undefined || !keep(history.owner, text)) this.forget(chat);
    }
  }

  private matching(owner: UndoOwner, editor: number, text: string) {
    const history = this.histories.get(owner.chat);
    if (history && same(owner, history.owner) && current(history) === text &&
        (text || history.emptyEditor === editor)) return history;
    this.forget(owner.chat);
    return undefined;
  }

  private store(history: History) {
    this.forget(history.owner.chat);
    // Keep the most recent edits under one hard budget, including redo.
    let remaining = LIMIT;
    const trim = (list: Step[]) => {
      for (let i = list.length - 1; i >= 0; --i) {
        const cost = list[i]!.bytes;
        if (cost > remaining) {
          list.splice(0, i + 1);
          break;
        }
        remaining -= cost;
      }
    };
    trim(history.redo);
    trim(history.undo);
    if (!current(history)) return;
    this.histories.set(history.owner.chat, history);
    const entries = [...this.histories.values()].reverse();
    for (let i = 1; i < entries.length; ++i) {
      const older = entries[i]!;
      if (i < MAX_DRAFT_ENTRIES) {
        trim(older.undo);
        trim(older.redo);
        if (current(older)) continue;
      }
      this.forget(older.owner.chat);
    }
  }

  observe(owner: UndoOwner, editor: number, before: DraftPosition, after: DraftPosition, type: string, time: number) {
    if ((!after.text && type !== 'historyUndo') || !plainDraftPosition(before) || !plainDraftPosition(after) || before.text === after.text) {
      this.forget(owner.chat);
      return;
    }
    const history: History = this.matching(owner, editor, before.text) ?? { owner, undo: [], redo: [] };
    history.emptyEditor = after.text ? undefined : editor;
    const { undo, redo } = history;
    const reversing = type === 'historyUndo';
    if (reversing || type === 'historyRedo') {
      // The native engine may combine many keystrokes in a different
      // grouping. Mirror only a known boundary or part of that insertion.
      const from = reversing ? undo : redo;
      while (from.length && from.at(-1)?.editor === editor) {
        const item = from.pop()!;
        const split = splitInsertion(item, after);
        if (split) {
          undo.push(split[0]);
          redo.push(split[1]);
          if (undo.length + redo.length > STEPS) (undo.length > redo.length ? undo : redo).shift();
          this.store(history);
          return;
        }
        (reversing ? redo : undo).push(item);
        if (current(history) === after.text) return;
      }
      this.forget(owner.chat);
      return;
    }
    if (!['insertText', 'insertLineBreak', 'deleteContentBackward', 'deleteContentForward'].includes(type)) {
      this.forget(owner.chat);
      return;
    }

    const prior = undo.at(-1);
    if (!redo.length && prior?.editor === editor && prior.type === type &&
        type !== 'insertLineBreak' && time >= prior.time && time - prior.time < 1200 &&
        before.start === before.end && prior.after.start === before.start &&
        prior.after.end === before.end && !/\s/.test(after.text.slice(before.start, after.start))) {
      undo.pop();
      before = prior.before;
    }
    redo.length = 0;
    undo.push(step(before, after, type, time, editor));
    if (undo.length > STEPS) undo.shift();
    this.store(history);
  }

  // Menu enablement must not consume steps or discard any other editor.
  available(owner: UndoOwner, editor: number, value: string, redo: boolean): boolean {
    const history = this.histories.get(owner.chat);
    if (!history || !same(owner, history.owner) || current(history) !== value ||
        (!value && history.emptyEditor !== editor)) return false;
    const step = (redo ? history.redo : history.undo).at(-1);
    return !!step && step.editor !== editor;
  }

  restore(owner: UndoOwner, editor: number, value: string, redo: boolean) {
    const history = this.matching(owner, editor, value);
    if (!history) return;
    const from = redo ? history.redo : history.undo;
    const step = from.at(-1);
    if (!step || step.editor === editor) return;
    from.pop();
    (redo ? history.undo : history.redo).push(step);
    // A controlled replacement discards native redo. The previously
    // observed boundaries beyond it are now ours to replay as well.
    for (const item of history.redo) item.editor = -1;
    const position = redo ? step.after : step.before;
    history.emptyEditor = position.text ? undefined : editor;
    return { ...position };
  }
}
