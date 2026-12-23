import { isThemePresetId, type ResolvedScheme, type ThemePresetId } from './themes';

export const APPEARANCE_CHANGE_EVENT = 'truongcode:appearance-change';

// A preview changes only the current document. A new preferences update
// takes ownership even when its colors happen to match the preview.
const previews = new WeakMap<HTMLElement, { invalidate: () => void }>();

function paint(root: HTMLElement, scheme: ResolvedScheme, preset: ThemePresetId) {
  const changed = root.dataset.resolvedScheme !== scheme || root.dataset.themePreset !== preset;
  if (!changed) return;
  root.dataset.resolvedScheme = scheme;
  root.dataset.themePreset = preset;
  if (typeof window === 'undefined') return;
  try {
    // Repaint syntax and terminal colors consistently with the workbench.
    window.dispatchEvent(new Event(APPEARANCE_CHANGE_EVENT));
  } catch {
    /* appearance still applies through the dataset attributes */
  }
}

export function applyDocumentTheme(root: HTMLElement, scheme: ResolvedScheme, preset: ThemePresetId) {
  const preview = previews.get(root);
  previews.delete(root);
  paint(root, scheme, preset);
  preview?.invalidate();
}

export function startThemePreview(root: HTMLElement, saved: ThemePresetId, invalidate: () => void) {
  if (previews.has(root) || root.dataset.resolvedScheme !== 'dark' ||
      root.dataset.themePreset !== saved || !isThemePresetId(saved)) return null;
  const owner = { invalidate };
  previews.set(root, owner);
  let visible = saved;
  const current = () => previews.get(root) === owner &&
    root.dataset.resolvedScheme === 'dark' && root.dataset.themePreset === visible;

  return {
    valid: current,
    show(preset: ThemePresetId) {
      if (!current() || !isThemePresetId(preset)) return false;
      visible = preset;
      paint(root, 'dark', preset);
      return current();
    },
    close() {
      const restore = current() && visible !== saved;
      if (previews.get(root) === owner) previews.delete(root);
      if (restore) paint(root, 'dark', saved);
    },
  };
}
