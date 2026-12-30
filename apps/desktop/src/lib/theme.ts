// Entry point code. Only resolve storage keys once the native history is bound.
// The full preferences load still owns migration and validation at React mount.
import { historyKey } from './historyNamespace';
import { normalizeThemePreset, resolveScheme, type ThemePresetId } from './themes';

export const PREFERENCES_NAME = 'truongcode.ui.preferences.v2';
export const LEGACY_PREFERENCES_NAME = 'truongcode.ui.preferences.v1';

function savedColors(): { scheme: 'light' | 'dark' | 'system'; preset: ThemePresetId } | undefined {
  try {
    for (const name of [PREFERENCES_NAME, LEGACY_PREFERENCES_NAME]) {
      const raw = localStorage.getItem(historyKey(name));
      if (!raw) continue;
      let record: unknown;
      try {
        record = JSON.parse(raw);
      } catch {
        continue;
      }
      // A parsed non-record defaults to dark, just like parsePreferences.
      if (!record || typeof record !== 'object' || Array.isArray(record)) return;
      const { colorScheme, themePreset } = record as Record<string, unknown>;
      return {
        scheme: colorScheme === 'light' || colorScheme === 'system' ? colorScheme : 'dark',
        preset: normalizeThemePreset(themePreset),
      };
    }
  } catch {
    // The startup canvas must still work when storage is unavailable.
  }
}

/** Paint only the main window while its larger workbench module loads. */
export function paintStartupTheme(root: HTMLElement) {
  const colors = savedColors();
  if (!colors) return;
  const { scheme, preset } = colors;
  root.dataset.themePreset = preset;
  root.dataset.resolvedScheme = resolveScheme(scheme, false);
  if (scheme !== 'system') return;
  try {
    const query = window.matchMedia('(prefers-color-scheme: light)');
    const paint = () => { root.dataset.resolvedScheme = resolveScheme(scheme, query.matches); };
    paint();
    query.addEventListener?.('change', paint);
    return () => query.removeEventListener?.('change', paint);
  } catch {
    // No media query support. Keep the default dark scheme.
  }
}
