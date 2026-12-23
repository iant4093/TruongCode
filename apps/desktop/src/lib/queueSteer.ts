import type { QueuedPrompt } from './followups';
import type { ActiveSteer } from './steering';

export interface QueueSteer {
  item: QueuedPrompt;
  items: readonly QueuedPrompt[];
  target: ActiveSteer;
  title: string;
  owner: number;
  tab: string | null;
  held: boolean;
  delivery?: SteerDelivery;
}

export type Withdrawal = Readonly<{ id: string; status: 'ready' | 'waiting' | 'unconfirmed' }>;

export type DeliveryAction = 'delivered' | { check: string } | undefined;

/** Admission and persistence are separate. A broadcast may arrive before
 * the IPC reply, after completion, or be missed. Keep only bounded candidate
 * IDs for an exact text match and request at most one final storage check. */
export class SteerDelivery {
  private early = new Set<string>();
  private receipt: string | null = null;
  private checking = false;
  private settled = false;
  private action: Withdrawal | null = null;
  ended = false;

  constructor(readonly prompt: string) {}

  injected(id: string, text: string): DeliveryAction {
    if (text !== this.prompt || typeof id !== 'string' || id.length !== 36) return;
    if (this.receipt === id) {
      this.settled = true;
      this.action = null;
      return 'delivered';
    }
    if (!this.receipt && this.early.size < 16) this.early.add(id);
  }

  admitted(id: string): DeliveryAction {
    if (this.receipt) return;
    this.receipt = id;
    if (this.early.has(id)) {
      this.settled = true;
      return 'delivered';
    }
    if (!this.ended) this.action = { id, status: 'ready' };
    return this.check();
  }

  finished(): DeliveryAction {
    this.ended = true;
    if (this.action?.status !== 'waiting') this.action = null;
    return this.check();
  }

  get withdrawal(): Withdrawal | null {
    return this.ended ? null : this.action;
  }

  beginWithdrawal(review: Withdrawal): boolean {
    if (this.withdrawal !== review || review.status !== 'ready') return false;
    this.action = { id: review.id, status: 'waiting' };
    return true;
  }

  // A persisted injection always wins, even if a late reply claims success.
  // A refusal, timeout or older host must never delete or requeue the text.
  settleWithdrawal(confirmed: boolean): DeliveryAction | 'withdrawn' {
    if (this.action?.status !== 'waiting') return;
    const { id } = this.action;
    this.action = null;
    if (confirmed) {
      this.settled = true;
      return 'withdrawn';
    }
    if (!this.ended) this.action = { id, status: 'unconfirmed' };
    return this.check();
  }

  private check(): DeliveryAction {
    if (this.settled || this.action?.status === 'waiting') return;
    if (!this.ended || this.checking || !this.receipt) return;
    this.checking = true;
    return { check: this.receipt };
  }
}
