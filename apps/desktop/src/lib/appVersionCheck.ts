import { useEffect, useEffectEvent, useLayoutEffect, useRef, useState, useSyncExternalStore } from 'react';
import { getCurrentWebview } from '@tauri-apps/api/webview';
import { checkUpdateFeed, type UpdateFeedStatus } from '../contract';
import { isTauri } from './tauri';
import { initialUpdateState, updateReducer, type UpdateState } from './update';
import { watchVisibility, windowVisible } from './visibility';

// Separate from workspace preferences and portable settings. Only an explicit
// local choice in the main webview can opt this installation into a feed read.
export const STARTUP_UPDATE_CHECK = 'truongcode.ui.startupUpdateCheck.v1';
const attempted = STARTUP_UPDATE_CHECK + '.attempted';

export function mainWindow() {
  try {
    return isTauri() && getCurrentWebview().label === 'main';
  } catch {
    return false;
  }
}

export function startupCheckEnabled() {
  try {
    return mainWindow() && localStorage.getItem(STARTUP_UPDATE_CHECK) === 'on';
  } catch {
    return false;
  }
}

function subscribe(change: () => void) {
  const storage = (event: StorageEvent) => {
    if (event.key === STARTUP_UPDATE_CHECK || event.key === null) change();
  };
  window.addEventListener('storage', storage);
  window.addEventListener(STARTUP_UPDATE_CHECK, change);
  return () => {
    window.removeEventListener('storage', storage);
    window.removeEventListener(STARTUP_UPDATE_CHECK, change);
  };
}

export function useStartupCheckPreference() {
  const enabled = useSyncExternalStore(subscribe, startupCheckEnabled, () => false);
  const [error, setError] = useState(false);
  function change(next: boolean) {
    if (!mainWindow()) return;
    try {
      if (next) localStorage.setItem(STARTUP_UPDATE_CHECK, 'on');
      else localStorage.removeItem(STARTUP_UPDATE_CHECK);
      setError(startupCheckEnabled() !== next);
    } catch {
      setError(true);
    }
    // Retire this launch's request even if storage refused an opt-out.
    window.dispatchEvent(new Event(STARTUP_UPDATE_CHECK));
  }
  return { supported: mainWindow(), enabled, error, change };
}

// The native updater owns release selection. Keep malformed or stale metadata
// out of unsolicited notices. Manual checks still show their usual diagnostics.
function release(version: string | null) {
  const match = version && version.length <= 128 &&
    /^v?(0|[1-9]\d{0,8})\.(0|[1-9]\d{0,8})\.(0|[1-9]\d{0,8})(?:[-+][a-zA-Z0-9][a-zA-Z0-9.+-]*)?$/.exec(version);
  return match ? match.slice(1).map(Number) : null;
}

export function startupOffer(current: string, feed: UpdateFeedStatus): UpdateState | null {
  const installed = release(current);
  const candidate = release(feed.version);
  if (!feed.available || !installed || !candidate) return null;
  const difference = candidate.findIndex((part, index) => part !== installed[index]);
  if (difference < 0 || candidate[difference] < installed[difference]) return null;
  const checking = updateReducer(initialUpdateState(), { type: 'check-started' });
  const offer = updateReducer(checking, { type: 'check-succeeded', feed });
  return offer.phase === 'available' ? offer : null;
}

interface Launch {
  enabled: boolean;
  active?: boolean;
  started?: boolean;
  request?: Promise<UpdateFeedStatus>;
  dismiss?: () => void;
}

function retire(launch: Launch) {
  launch.enabled = false;
  launch.dismiss?.();
  launch.dismiss = undefined;
}

function foreground() {
  return windowVisible() && document.hasFocus() && !document.querySelector('[aria-modal="true"], dialog[open]');
}

/** Check at most once when the initial main window is ready for use. No
 * timer, install or retries. Enabling the switch takes effect next launch.
 * A manual request may join an outstanding check, taking over its result. */
export function useStartupUpdate(
  version: string | null,
  idle: boolean,
  available: () => boolean,
  publish: (offer: UpdateState) => (() => void) | undefined,
) {
  const [enrolled] = useState(startupCheckEnabled);
  const launch = useRef<Launch>({ enabled: enrolled }).current;
  useLayoutEffect(() => {
    if (!launch.enabled) return;
    launch.active = true;
    const stop = subscribe(() => retire(launch));
    return () => {
      launch.active = false;
      stop();
    };
  }, [launch]);

  const attempt = useEffectEvent(async () => {
    if (launch.started || !launch.enabled || !launch.active || !version || !release(version) || !idle ||
        !available() || !foreground() || !startupCheckEnabled()) return;
    launch.started = true;
    try {
      // The renderer can reload without restarting the application.
      if (sessionStorage.getItem(attempted) === version) return;
      sessionStorage.setItem(attempted, version);
      if (sessionStorage.getItem(attempted) !== version) return;
      launch.request = checkUpdateFeed();
      const result = startupOffer(version, await launch.request);
      if (result && launch.enabled && launch.active && startupCheckEnabled() && foreground() && available()) {
        launch.dismiss = publish(result);
      }
    } catch {
      // An optional check must never interrupt startup or replace a manual error.
    } finally {
      launch.request = undefined;
    }
  });
  useEffect(() => {
    if (!idle || !version || launch.started || !launch.enabled) return;
    const check = () => { void attempt(); };
    check();
    if (launch.started) return;
    const stop = watchVisibility(check);
    window.addEventListener('focus', check);
    return () => {
      stop();
      window.removeEventListener('focus', check);
    };
  }, [launch, version, idle]);

  return () => {
    retire(launch);
    return launch.request ?? checkUpdateFeed();
  };
}
