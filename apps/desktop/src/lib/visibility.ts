import { useSyncExternalStore } from 'react';

/** Switching apps leaves visible side-by-side windows live. Minimize and hide pause visual work. */
export function windowVisible(): boolean {
  return typeof document !== 'undefined' && !document.hidden && document.visibilityState !== 'hidden';
}

export function watchVisibility(changed: () => void) {
  document.addEventListener('visibilitychange', changed);
  return () => document.removeEventListener('visibilitychange', changed);
}

export function useWindowVisible() {
  return useSyncExternalStore(watchVisibility, windowVisible, () => false);
}
