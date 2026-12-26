import { onAction } from '@tauri-apps/plugin-notification';
import type { PluginListener } from '@tauri-apps/api/core';

const LIMIT = 32;
const LIFETIME = 5 * 60_000;

export type NotificationDelivery = {
  ready: () => Promise<void>;
  issue: () => { id: number; extra: { truongcodeTap: string }; revoke: () => void } | undefined | false;
};

/** Only the random receipt travels with the notification. The webview owns
 * all routing state. Desktop plugins report ordinary clicks as "tap", only
 * for notifications sent while an action listener existed. */
export class NotificationActivations<T> {
  private readonly receipts = new Map<string, { id: number; sent: number; target: T }>();
  private epoch = 0;
  private listening?: Promise<void>;
  private listener?: PluginListener;

  constructor(private readonly activate: (target: T, active: () => boolean) => void) {}

  private listen(): Promise<void> {
    if (this.listening) return this.listening;
    // A failed plugin call must not prevent an ordinary notification. Do
    // not accumulate listeners if the bridge is slow or never responds.
    const pending = new Promise<void>((resolve) => {
      const timer = setTimeout(resolve, 1500);
      void Promise.resolve().then(() => onAction((event) => {
        if (this.listening !== pending || event?.actionId !== 'tap') return;
        const notice = event.notification;
        const token = notice?.extra?.truongcodeTap;
        if (typeof token !== 'string') return;
        const hit = this.receipts.get(token);
        if (!hit || notice?.id !== hit.id) return;
        this.receipts.delete(token);
        const epoch = this.epoch;
        const active = () => {
          const age = Date.now() - hit.sent;
          return epoch === this.epoch && age >= 0 && age < LIFETIME;
        };
        if (active()) this.activate(hit.target, active);
      })).then((listener) => {
        if (this.listening === pending) this.listener = listener;
        else return listener.unregister();
      }).catch(() => {
        if (this.listening === pending) this.listening = undefined;
      }).finally(() => {
        clearTimeout(timer);
        resolve();
      });
    });
    this.listening = pending;
    return pending;
  }

  /** Prepare before awaiting permission. Validate again synchronously at
   * dispatch so late permission or subscription results cannot revive a tap. */
  prepare(target: T, current: () => boolean): NotificationDelivery {
    const epoch = this.epoch;
    const live = () => epoch === this.epoch && current();
    return {
      ready: async () => { if (live()) await this.listen(); },
      issue: () => {
        if (!live()) return false;
        if (!this.listener) return;
        try {
          const token = crypto.randomUUID();
          if (this.receipts.has(token)) return;
          // The plugin uses a signed i32 for this public identifier.
          const id = Number.parseInt(token.slice(0, 7), 16) + 1;
          if (this.receipts.size >= LIMIT) {
            const oldest = this.receipts.keys().next().value;
            if (oldest) this.receipts.delete(oldest);
          }
          this.receipts.set(token, { id, sent: Date.now(), target });
          return { id, extra: { truongcodeTap: token }, revoke: () => this.receipts.delete(token) };
        } catch {
          // No cryptographic random source. Preserve the plain notification.
          return;
        }
      },
    };
  }

  retire() {
    this.epoch++;
    this.receipts.clear();
  }

  dispose() {
    this.retire();
    this.listening = undefined;
    const prior = this.listener;
    this.listener = undefined;
    if (prior) void prior.unregister().catch(() => undefined);
  }
}
