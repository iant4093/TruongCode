import { useSyncExternalStore } from 'react';

let inTray = false;
const nativeChange = 'truongcode-tray-visibility';

/** Switching apps leaves visible side-by-side windows live. Minimize and hide pause visual work. */
export function windowVisible(): boolean {
  return typeof document !== 'undefined' && !inTray && !document.hidden && document.visibilityState !== 'hidden';
}

export function watchVisibility(changed: () => void) {
  document.addEventListener('visibilitychange', changed);
  window.addEventListener(nativeChange, changed);
  return () => {
    window.removeEventListener(nativeChange, changed);
    document.removeEventListener('visibilitychange', changed);
  };
}

export function useWindowVisible() {
  return useSyncExternalStore(watchVisibility, windowVisible, () => false);
}

function setInTray(hidden: boolean) {
  if (hidden === inTray) return;
  inTray = hidden;
  if (hidden) {
    // Only the workbench's own local previews. Never start playback on
    // restore or send commands to pages in a separate browser WebView.
    for (const player of document.querySelectorAll<HTMLMediaElement>('video[data-video-preview], audio[data-audio-preview]')) {
      if (!player.paused) player.pause();
    }
  }
  window.dispatchEvent(new Event(nativeChange));
}

/** One binding in the main Windows workbench. Visibility events can
 * arrive during setup or while an older native query is still pending. */
export function observeTrayVisibility(
  listen: (hidden: boolean, notify: () => void) => Promise<() => void>,
  isVisible: () => Promise<boolean>,
) {
  let closed = false;
  let version = 0;
  const stops: (() => void)[] = [];
  const check = () => {
    if (closed) return;
    const current = ++version;
    void isVisible().then((visible) => {
      if (!closed && current === version && typeof visible === 'boolean') setInTray(!visible);
    }).catch(() => undefined);
  };
  const bind = async (hidden: boolean) => {
    try {
      const stop = await listen(hidden, () => {
        if (closed) return;
        // Suspend immediately when hidden. A delayed show cannot resume
        // a newer hidden window without a positive native check.
        if (hidden) setInTray(true);
        check();
      });
      if (closed) stop();
      else stops.push(stop);
    } catch {
      // Native focus and document events still operate independently.
    }
  };
  window.addEventListener('focus', check);
  void Promise.all([bind(true), bind(false)]).then(check);
  return () => {
    closed = true;
    window.removeEventListener('focus', check);
    for (const stop of stops) stop();
    setInTray(false);
  };
}
