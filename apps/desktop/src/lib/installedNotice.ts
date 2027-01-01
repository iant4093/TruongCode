import { useEffect, useEffectEvent, useRef, useState, useSyncExternalStore } from 'react';
import { mainWindow } from './appVersionCheck';
import { installedHighlights, stableRelease } from './releaseHighlights';
import { watchVisibility, windowVisible } from './visibility';

// Device preferences. No project, account, workspace or conversation data.
export const INSTALLED_VERSION = 'truongcode.ui.installedVersion.v1';
export const HIDE_HIGHLIGHTS = 'truongcode.ui.hideHighlights.v1';

export function highlightsEnabled() {
  try {
    return mainWindow() && localStorage.getItem(HIDE_HIGHLIGHTS) === null;
  } catch {
    return false;
  }
}

function subscribe(render: () => void) {
  const storage = (event: StorageEvent) => {
    if (event.key === HIDE_HIGHLIGHTS || event.key === null) render();
  };
  window.addEventListener('storage', storage);
  window.addEventListener(HIDE_HIGHLIGHTS, render);
  return () => {
    window.removeEventListener('storage', storage);
    window.removeEventListener(HIDE_HIGHLIGHTS, render);
  };
}

export function useHighlightPreference(version: string | null) {
  const enabled = useSyncExternalStore(subscribe, highlightsEnabled, () => false);
  const [error, setError] = useState(false);
  const supported = mainWindow() && !!installedHighlights(version);
  function change(show: boolean) {
    if (!supported || !mainWindow()) return;
    try {
      if (show) localStorage.removeItem(HIDE_HIGHLIGHTS);
      else localStorage.setItem(HIDE_HIGHLIGHTS, 'off');
      setError(highlightsEnabled() !== show);
    } catch {
      setError(true);
    }
    window.dispatchEvent(new Event(HIDE_HIGHLIGHTS));
  }
  return { enabled, supported, change, error };
}

/** Keep the high-water mark on downgrades. Opening an older installation,
 * then the same newer one again, should not repeat an announcement. */
export function recordInstalledVersion(version: string): boolean {
  if (!mainWindow() || !stableRelease.test(version)) return false;
  try {
    const previous = localStorage.getItem(INSTALLED_VERSION);
    const known = previous && stableRelease.test(previous);
    if (known) {
      const parts = previous.split('.').map(Number);
      const next = version.split('.').map(Number);
      const index = next.findIndex((n, i) => n !== parts[i]);
      if (index < 0 || next[index] < parts[index]) return false;
    }
    localStorage.setItem(INSTALLED_VERSION, version);
    return !!known && localStorage.getItem(INSTALLED_VERSION) === version && highlightsEnabled();
  } catch {
    return false;
  }
}

export function useInstalledNotice(
  version: string | null,
  idle: boolean,
  available: () => boolean,
  announce: (version: string) => void,
) {
  const done = useRef(false);
  const check = useEffectEvent(() => {
    if (done.current || !version || !idle || !available() || !mainWindow() ||
        !windowVisible() || !document.hasFocus() || document.querySelector('[aria-modal="true"], dialog[open]')) return;
    done.current = true;
    if (installedHighlights(version) && recordInstalledVersion(version)) announce(version);
  });
  useEffect(() => {
    if (!idle || !version || done.current || !mainWindow()) return;
    const ready = () => check();
    ready();
    if (done.current) return;
    const stop = watchVisibility(ready);
    window.addEventListener('focus', ready);
    return () => {
      stop();
      window.removeEventListener('focus', ready);
    };
  }, [version, idle]);
}
