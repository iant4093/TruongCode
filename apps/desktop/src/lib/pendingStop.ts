import type { WorkbenchState } from './workbench';

type Owner = Pick<WorkbenchState, 'workspacePath' | 'activeSessionId' | 'streamingTurnId'>;
const HOLD_MS = 15_000;

/**
 * A local optimistic turn can be visible before send_prompt reaches the host.
 * Its UI id is useful only to identify the Stop button. The only authority to
 * cancel is a verified receipt from this same invocation.
 */
export class PendingStop {
  readonly workspace: string;
  readonly session: string | null;
  private readonly turn: string | null;
  private deadline = 0;
  private timer: number | null = null;
  requested = false;

  constructor(owner: Owner) {
    this.workspace = owner.workspacePath;
    this.session = owner.activeSessionId;
    this.turn = owner.streamingTurnId;
  }

  visible(owner: Owner, session = this.session): boolean {
    return this.turn !== null && owner.workspacePath === this.workspace &&
      owner.activeSessionId === session && owner.streamingTurnId === this.turn;
  }

  hold(onTimeout: () => void) {
    if (this.timer !== null) return;
    this.requested = true;
    this.deadline = Date.now() + HOLD_MS;
    this.timer = window.setTimeout(() => {
      this.discard();
      onTimeout();
    }, HOLD_MS);
  }

  /** Check the clock too. Suspended WebViews may deliver the timer late. */
  consume(): boolean {
    const valid = this.timer !== null && Date.now() < this.deadline;
    this.discard();
    return valid;
  }

  discard() {
    if (this.timer !== null) window.clearTimeout(this.timer);
    this.timer = null;
  }
}
