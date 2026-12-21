// The local IPC bridge has no write cancellation. A response deadline starts
// a *read*, never a second decision. Only a completed, unaccepted command
// followed by a fresh positive pending check lets the user try again.
export type ReplyOutcome = 'accepted' | 'late' | 'absent' | 'retry' | 'discarded';

export type ReplyStatus = {
  phase: 'sending' | 'checking' | 'waiting' | 'unknown';
  check: () => void;
};

export type ReplyProgress<Request> = ReplyStatus & { request: Request };

type Attempt<Request> = {
  request: Request;
  cancel: () => void;
  observed: () => void;
};

/** One synchronous claim per queue head, independent of a dock/dialog mount. */
export class PendingReply<Request extends { id: string }> {
  private attempt: Attempt<Request> | null = null;
  private readonly closed = new Set<string>();

  constructor(
    private readonly timeout: number,
    private readonly report: (progress: ReplyProgress<Request> | null) => void,
  ) {}

  retired(id: string): boolean {
    return this.closed.has(id);
  }

  /** Late snapshots and duplicate events must not reopen a finished prompt. */
  retire(id: string) {
    this.closed.add(id);
    if (this.closed.size > 256) {
      const first = this.closed.values().next();
      if (!first.done) this.closed.delete(first.value);
    }
    if (this.attempt?.request.id === id) this.attempt.observed();
  }

  clear() {
    this.attempt?.cancel();
  }

  submit(
    request: Request,
    send: () => Promise<boolean>,
    pending: () => Promise<boolean | undefined>,
  ): Promise<ReplyOutcome> {
    if (this.retired(request.id) || this.attempt?.request.id === request.id) {
      return Promise.resolve('discarded');
    }
    this.clear();
    return new Promise((resolve) => {
      // A hidden webview may throttle timers. A late receipt still cannot
      // promote a one-time decision to a persistent chat setting.
      const deadline = Date.now() + this.timeout;
      let expired = false;
      let settled = false;
      let observed = false;
      let probing = false;
      let probe = 0;
      let checkTimer: ReturnType<typeof setTimeout> | undefined;
      const active = () => this.attempt === attempt;
      const finish = (result: ReplyOutcome) => {
        if (!active()) return;
        clearTimeout(timer);
        clearTimeout(checkTimer);
        this.attempt = null;
        this.report(null);
        resolve(result);
      };
      const attempt: Attempt<Request> = {
        request,
        cancel: () => finish('discarded'),
        observed: () => {
          // A matching resolution can precede the IPC acknowledgment.
          // Granting future access still requires our own timely receipt.
          observed = true;
          if (settled || expired) finish('discarded');
        },
      };
      const report = (phase: ReplyStatus['phase']) => this.report({ request, phase, check });
      const check = () => {
        if (!active() || probing || observed) return;
        probing = true;
        const ticket = ++probe;
        report('checking');
        const receive = (value?: boolean) => {
          if (!active() || ticket !== probe || !probing) return;
          probing = false;
          clearTimeout(checkTimer);
          if (value === false) finish('absent');
          else if (value === true && settled) finish('retry');
          else report(value === true ? 'waiting' : 'unknown');
        };
        checkTimer = setTimeout(() => receive(), 5_000);
        void invoke(pending).then(receive, () => receive());
      };
      this.attempt = attempt;
      const timer = setTimeout(() => {
        expired = true;
        if (observed) finish('discarded');
        else check();
      }, this.timeout);
      report('sending');
      const receive = (accepted: boolean) => {
        if (!active()) return;
        settled = true;
        clearTimeout(timer);
        if (accepted === true) finish(expired || Date.now() >= deadline ? 'late' : 'accepted');
        else if (observed) finish('discarded');
        else {
          // A check that started before settlement cannot establish that
          // the command failed. Supersede it with a fresh read.
          clearTimeout(checkTimer);
          probing = false;
          check();
        }
      };
      void invoke(send).then(receive, () => receive(false));
    });
  }
}

// Normalize synchronous bridge failures without deferring the write.
async function invoke<T>(task: () => Promise<T>) {
  return task();
}

export function replyStatusMessage(phase: ReplyStatus['phase']): string {
  switch (phase) {
    case 'sending': return 'Sending…';
    case 'checking': return 'Checking whether the request is still open…';
    case 'waiting': return 'The request is still open. Waiting for your earlier reply to finish.';
    case 'unknown': return 'Couldn’t verify delivery. Check again before making another choice.';
  }
}
