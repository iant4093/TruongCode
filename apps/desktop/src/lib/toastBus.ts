// Tiny toast bridge for DOM-level modules (T27 context menus) that live
// outside React props. App subscribes once and forwards to its existing toast
// stack; emitting without a subscriber is a silent no-op (unit tests, preview).

export type ToastKind = 'success' | 'error' | 'info';
export type ToastListener = (kind: ToastKind, text: string) => void;

const listeners = new Set<ToastListener>();

export function emitToast(kind: ToastKind, text: string): void {
  for (const listener of [...listeners]) {
    listener(kind, text);
  }
}

export function subscribeToasts(listener: ToastListener): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}
