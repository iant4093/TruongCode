import type { QueueTarget } from '../contract';
import { queuedQuestionStart, sameQueueTarget, type QueuedPrompt } from './followups';

export interface QueueEdit {
  readonly item: QueuedPrompt;
  readonly owner: QueueTarget;
  readonly questionStart?: number;
  draft: {
    text: string;
    full?: true;
    start: number;
    end: number;
    direction: 'none' | 'forward' | 'backward';
    top: number;
  };
}

export interface QueueEditor {
  resume: QueueEdit | undefined;
  start(item: QueuedPrompt): QueueEdit | undefined;
  remember(edit: QueueEdit, draft: QueueEdit['draft']): boolean;
  cancel(edit: QueueEdit): boolean;
}

type Rows = readonly QueuedPrompt[];

/** Expand only the original witnessed prefix. An explicit full-text edit can
 * remove or replace it, in which case the new prompt is just literal text. */
export function queueEditContent(edit: QueueEdit) {
  const { item, owner, questionStart, draft } = edit;
  if (questionStart !== queuedQuestionStart(item, owner)) return;
  const prefix = item.text.slice(0, questionStart ?? 0);
  const text = draft.full ? draft.text.trimStart() : prefix + draft.text;
  const question = text.startsWith(prefix) ? text.slice(prefix.length)
    : text.trimEnd() === prefix.trimEnd() ? '' : text;
  return { text, question };
}

// Window-local only. Row IDs are bucket-local and can be reused. Neither a
// reconstructed queue nor a different chat can adopt an unfinished edit.
export class QueueEdits {
  private readonly active = new WeakMap<QueuedPrompt, QueueEdit>();
  private readonly missed = new WeakSet<QueuedPrompt>();

  editing(rows: Rows) {
    const item = rows.find(row => this.active.has(row));
    return item && this.active.get(item);
  }

  start(item: QueuedPrompt, owner: QueueTarget) {
    const questionStart = queuedQuestionStart(item, owner);
    const text = item.text.slice(questionStart ?? 0);
    const end = text.length;
    const edit: QueueEdit = {
      item, owner: { ...owner }, questionStart, draft: { text, start: end, end, direction: 'none', top: 0 },
    };
    this.active.set(item, edit);
    return edit;
  }

  matches(edit: QueueEdit, rows: Rows, owner: QueueTarget | undefined) {
    return rows.includes(edit.item) && this.active.get(edit.item) === edit && sameQueueTarget(edit.owner, owner);
  }

  finish(edit: QueueEdit, replacement?: QueuedPrompt) {
    if (this.active.get(edit.item) !== edit) return;
    this.active.delete(edit.item);
    if (replacement && this.missed.has(edit.item)) this.missed.add(replacement);
  }

  paused(rows: Rows) {
    return rows.some(row => (row.delivery && !row.sending) || this.missed.has(row));
  }

  /** Called at the completion event, before waiting for any resync. Even
   * immediate Save or Cancel cannot race that event and release the queue. */
  defer(rows: Rows) {
    if (!this.editing(rows) && !this.paused(rows)) return false;
    this.pause(rows);
    return true;
  }

  pause(rows: Rows) {
    for (const row of rows) this.missed.add(row);
  }

  resume(rows: Rows) {
    for (const row of rows) this.missed.delete(row);
  }

  /** Only the native first-send receipt can migrate a new thread's rows.
   * Migration preserves order, but stamps new immutable row objects. */
  adopt(before: Rows, after: Rows, destination: QueueTarget | undefined) {
    for (const [i, item] of before.entries()) {
      const next = after[i];
      if (!next || item.id !== next.id || item.text !== next.text || item.createdAt !== next.createdAt) continue;
      if (this.missed.has(item)) this.missed.add(next);
      const edit = this.active.get(item);
      if (!edit) continue;
      this.active.delete(item);
      if (destination?.kind === 'chat' && edit.owner.kind === 'draft' &&
          edit.owner.workspace === destination.workspace && (!next.target || sameQueueTarget(destination, next.target)) &&
          edit.questionStart === queuedQuestionStart(item, edit.owner) &&
          edit.questionStart === queuedQuestionStart(next, destination)) {
        this.active.set(next, { ...edit, item: next, owner: { ...destination } });
      } else {
        this.missed.add(next);
      }
    }
  }
}
