import type { TurnRequest } from './ledger';
import type { WorkbenchState } from './workbench';

type Owner = Pick<WorkbenchState, 'workspacePath' | 'activeSessionId' | 'streamingTurnId'> &
  Partial<Pick<WorkbenchState, 'activeSession' | 'turns'>>;
const HOLD_MS = 15_000;

/** Only a canonical host-issued UUID can address an accepted run. */
export function receivedTurnId(id: unknown): id is string {
  return typeof id === 'string' && /^[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/.test(id) &&
    id !== '00000000-0000-0000-0000-000000000000';
}

/**
 * A local optimistic turn can be visible before send_prompt reaches the host.
 * Its UI id is useful only to identify the Stop button. The only authority to
 * cancel is a verified receipt from this same invocation.
 */
export class PendingStop {
  readonly workspace: string;
  readonly session: string | null;
  private readonly turn: string | null;
  private readonly created?: number;
  private readonly request?: WeakRef<TurnRequest>;
  private inFlight?: (session: string | null) => boolean;
  private deadline = 0;
  private timer: number | null = null;
  requested = false;

  constructor(owner: Owner) {
    this.workspace = owner.workspacePath;
    this.session = owner.activeSessionId;
    this.turn = owner.streamingTurnId;
    this.created = owner.activeSession?.created_at;
    // A refreshed board can reuse a local turn number. Never hold a
    // second copy of a prompt or its attachments while checking identity.
    const request = owner.turns?.at(-1)?.request;
    if (request) this.request = new WeakRef(request);
  }

  visible(owner: Owner, session = this.session): boolean {
    if (this.turn === null || owner.workspacePath !== this.workspace ||
        owner.activeSessionId !== session || owner.streamingTurnId !== this.turn ||
        (this.session !== null && (session !== this.session || owner.activeSession?.created_at !== this.created))) return false;
    const turn = owner.turns?.at(-1);
    return !this.request || (turn?.id === this.turn && !!turn.request && turn.request === this.request.deref());
  }

  hold(onTimeout: () => void, inFlight?: (session: string | null) => boolean) {
    if (this.timer !== null) return;
    this.requested = true;
    this.inFlight = inFlight;
    this.deadline = Date.now() + HOLD_MS;
    const check = () => {
      // A send still awaiting its own receipt can remain here through
      // several slow admission checks. No timer ever sends an interrupt.
      if (this.inFlight?.(this.session)) {
        this.timer = window.setTimeout(check, HOLD_MS);
        return;
      }
      this.discard();
      onTimeout();
    };
    this.timer = window.setTimeout(check, HOLD_MS);
  }

  /** Recheck even when a suspended WebView hasn't fired its timer yet.
   * Without a live invocation the original one-shot deadline still applies. */
  consume(session = this.session): boolean {
    const valid = this.timer !== null && (this.inFlight ? this.inFlight(session) : Date.now() < this.deadline);
    this.discard();
    return valid;
  }

  discard() {
    if (this.timer !== null) window.clearTimeout(this.timer);
    this.timer = null;
    this.inFlight = undefined;
  }
}
