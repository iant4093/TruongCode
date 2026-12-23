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

export type DeliveryAction = 'delivered' | { check: string } | undefined;

/** Admission and persistence are separate. A broadcast may arrive before
 * the IPC reply, after completion, or be missed. Keep only bounded candidate
 * IDs for an exact text match and request at most one final storage check. */
export class SteerDelivery {
  private early = new Set<string>();
  private receipt: string | null = null;
  private checking = false;
  ended = false;

  constructor(readonly prompt: string) {}

  injected(id: string, text: string): DeliveryAction {
    if (text !== this.prompt || typeof id !== 'string' || id.length !== 36) return;
    if (this.receipt === id) return 'delivered';
    if (!this.receipt && this.early.size < 16) this.early.add(id);
  }

  admitted(id: string): DeliveryAction {
    this.receipt = id;
    if (this.early.has(id)) return 'delivered';
    return this.check();
  }

  finished(): DeliveryAction {
    this.ended = true;
    return this.check();
  }

  private check(): DeliveryAction {
    if (!this.ended || this.checking || !this.receipt) return;
    this.checking = true;
    return { check: this.receipt };
  }
}
