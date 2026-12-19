import { isTauri } from './tauri';

export const isWindowsPlatform = (): boolean =>
  typeof navigator !== 'undefined' &&
  (/^Win/i.test(navigator.platform) || /Windows NT/i.test(navigator.userAgent));

export const trayAvailable = (): boolean => isTauri() && isWindowsPlatform();

/**
 * Apply the most recent preference even if the previous native call is still
 * creating a menu. Ignore superseded toggles, including their error banners.
 */
export function trayPreferenceSync(save: (enabled: boolean) => Promise<void>) {
  let tail = Promise.resolve();
  return (enabled: boolean, rollback: () => void) => {
    let current = true;
    tail = tail.then(async () => {
      if (!current) return;
      try {
        await save(enabled);
      } catch {
        if (current) rollback();
      }
    });
    return () => { current = false; };
  };
}
