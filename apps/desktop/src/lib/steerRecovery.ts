import { displayedQueueTarget, plainSteerText } from './followups';
import { MAX_DRAFT_LENGTH } from './drafts';
import { SteerDelivery, type QueueSteer, type Withdrawal } from './queueSteer';
import { isPrivateCommand, isPrivatePrefix } from './secretCommands';
import { keepRejectedDraft, type RejectedDraft } from './sendRecovery';
import type { ActiveSteer } from './steering';
import type { WorkbenchState } from './workbench';

// Match MAX_PENDING_STEERS per conversation. A separate window-wide limit
// bounds text retained while switching between multiple active projects.
const PER_CHAT = 5;
const PER_WINDOW = 32;

// MAX_STEER_PROMPT_LENGTH is 50,000 Unicode scalar values. Rust trims
// Unicode White_Space, unlike String.trim (which also strips a leading BOM).
export function steerText(input: string): string | null {
  let start = 0;
  let end = input.length;
  const space = /\p{White_Space}/u;
  while (start < end && space.test(input[start])) start++;
  while (end > start && space.test(input[end - 1])) end--;
  const prompt = input.slice(start, end);
  if (!prompt || prompt.length > 2 * MAX_DRAFT_LENGTH || /[\ud800-\udfff]/u.test(prompt)) return null;
  return prompt.length <= MAX_DRAFT_LENGTH || [...prompt].length <= MAX_DRAFT_LENGTH ? prompt : null;
}

export interface DirectSteer {
  key: number;
  authored?: boolean;
  target: ActiveSteer;
  delivery: SteerDelivery;
  restore?: RejectedDraft;
}

export interface SteerRecovery extends DirectSteer {
  status: 'absent' | 'unknown' | 'withdrawn';
}

export type PendingSteer = { withdrawal: Withdrawal } & (
  { kind: 'direct'; entry: DirectSteer } | { kind: 'queue'; entry: QueueSteer }
);

/** Capture immutable button state at the admission / delivery boundary,
 * never by consulting a mutable receipt while React renders. */
export function pendingSteers(
  direct: Iterable<DirectSteer>, queued: Iterable<QueueSteer>,
): PendingSteer[] {
  const entries: PendingSteer[] = [];
  for (const entry of direct) {
    const withdrawal = entry.delivery.withdrawal;
    if (withdrawal) entries.push({ kind: 'direct', entry, withdrawal });
  }
  for (const entry of queued) {
    const withdrawal = entry.delivery?.withdrawal;
    if (withdrawal) entries.push({ kind: 'queue', entry, withdrawal });
  }
  // A repeated receipt cannot identify which local message to retain.
  const ids = new Set<string>();
  const duplicates = new Set<string>();
  for (const { withdrawal: { id } } of entries) {
    if (ids.has(id)) duplicates.add(id);
    ids.add(id);
  }
  return duplicates.size ? entries.filter(({ withdrawal }) => !duplicates.has(withdrawal.id)) : entries;
}

/** Eligibility to review a move. Only a confirmed withdrawal can be saved. */
export function plainDirectSteer({ restore, delivery }: DirectSteer): boolean {
  return !!restore && !restore.quotes.length && !restore.pendingAttachments.length &&
    restore.draft.trim() === delivery.prompt && plainSteerText(delivery.prompt);
}

export function canQueueWithdrawn(entry: SteerRecovery): boolean {
  return entry.status === 'withdrawn' && plainDirectSteer(entry);
}

function sameChat(a: ActiveSteer, b: ActiveSteer) {
  return a.turn.session_id === b.turn.session_id && a.turn.created_at === b.turn.created_at &&
    a.turn.workspace_path === b.turn.workspace_path;
}

export function steerChatDisplayed(board: WorkbenchState, entry: DirectSteer) {
  const owner = displayedQueueTarget(board);
  const { turn } = entry.target;
  return owner?.kind === 'chat' && owner.sessionId === turn.session_id &&
    owner.workspace === turn.workspace_path && owner.createdAt === turn.created_at;
}

/** Per App instance. Receipt tracking outlives the visible transcript, never
 * moves to another window and consumes no space in the follow-up queue. */
export class DirectSteers {
  private index = 0;
  private readonly reserved = new Set<ActiveSteer>();
  readonly pending = new Set<DirectSteer>();
  recovery: readonly SteerRecovery[] = [];

  reserve(target: ActiveSteer) {
    if (this.reserved.has(target)) return false;
    const targets = [...this.reserved, ...[...this.pending, ...this.recovery].map(entry => entry.target)];
    if (targets.length >= PER_WINDOW || targets.filter(other => sameChat(target, other)).length >= PER_CHAT) return false;
    this.reserved.add(target);
    return true;
  }

  release(target: ActiveSteer) { this.reserved.delete(target); }

  start(target: ActiveSteer, prompt: string, draft: RejectedDraft | undefined, authored = false): DirectSteer | null {
    if (!this.reserved.delete(target)) return null;
    // The runner normalizes the outside whitespace at admission. An expanded
    // command can only be copied as text, never submitted for expansion again.
    const delivery = new SteerDelivery(prompt);
    const restore = draft && draft.workspacePath === target.turn.workspace_path &&
      draft.sessionCreatedAt === target.turn.created_at && draft.activeSessionId === target.turn.session_id &&
      keepRejectedDraft(draft) && !draft.pendingAttachments.length &&
      !/^[\s\p{Cc}\p{Cf}]*[!/]/u.test(draft.draft) && !isPrivateCommand(draft.draft) &&
      !isPrivatePrefix(draft.draft) ? draft : undefined;
    const entry = { key: ++this.index, target, delivery, restore, authored: authored && !!restore };
    this.pending.add(entry);
    return entry;
  }

  retain(entry: DirectSteer, status: SteerRecovery['status']) {
    if (!this.pending.delete(entry)) return;
    this.recovery = [...this.recovery, { ...entry, status }].sort((a, b) => a.key - b.key);
  }

  remove(entry: SteerRecovery) {
    this.recovery = this.recovery.filter(other => entry !== other);
  }

  clear(removed?: ReadonlySet<string>) {
    const drop = (target: ActiveSteer) => !removed || removed.has(target.turn.session_id);
    for (const target of this.reserved) if (drop(target)) this.reserved.delete(target);
    for (const entry of this.pending) if (drop(entry.target)) this.pending.delete(entry);
    this.recovery = this.recovery.filter(entry => !drop(entry.target));
  }
}
