import { chordFromEvent, detectMacPlatform, type EffectiveKeymap, type KeyEventLike } from './keymap';

type PickerKey = KeyEventLike & Partial<Pick<KeyboardEvent, 'target' | 'defaultPrevented' | 'getModifierState'>>;

interface PickerContext {
  keymap?: EffectiveKeymap;
  mac?: boolean;
  anchor?: HTMLElement | null;
  /** Only the non-editable theme grid accepts Shift. In fields it extends selection. */
  allowShift?: boolean;
}

function ownsFocus(field: HTMLElement | null, event: PickerKey): boolean {
  if (!field || !field.isConnected || event.target !== field ||
      field.ownerDocument.activeElement !== field || field.ownerDocument.hidden ||
      field.closest('[inert],[hidden],[aria-hidden="true"],[aria-disabled="true"],:disabled,[readonly],[role="alertdialog"]')) {
    return false;
  }
  const overlays = field.ownerDocument.querySelectorAll('[aria-modal="true"],[role="alertdialog"],[role="menu"],dialog[open]');
  return Array.from(overlays).every(overlay => overlay.contains(field));
}

/** AppKit list navigation in a focused picker. Keep the typed shortcut on
 * alternate Latin layouts and fall back to the physical key on non-Latin
 * ones. A configured shortcut on either key takes priority. */
export function pickerStep(event: PickerKey, { keymap, mac, anchor, allowShift }: PickerContext = {}) {
  if (!event.ctrlKey || event.metaKey || event.altKey || (event.shiftKey && !allowShift) ||
      event.defaultPrevented || event.isComposing || event.keyCode === 229 ||
      event.getModifierState?.('AltGraph') || !(mac ?? keymap?.isMac ?? detectMacPlatform())) return null;
  const letter = /^\p{L}$/u.test(event.key) && !/^\p{Script=Latin}$/u.test(event.key)
    ? event.code === 'KeyN' ? 'n' : event.code === 'KeyP' ? 'p' : ''
    : event.key.toLowerCase();
  if (letter !== 'n' && letter !== 'p') return null;
  if (keymap) {
    const logical = (event.shiftKey ? 'Ctrl+Shift+' : 'Ctrl+') + letter.toUpperCase();
    const physical = chordFromEvent(event, true);
    if (keymap.byChord[logical] || (physical && keymap.byChord[physical])) return null;
  }
  if (anchor !== undefined && !ownsFocus(anchor, event)) return null;
  return letter === 'n' ? 'next' : 'previous';
}

/** Editable pickers use plain arrows. Leave modified arrows with the
 * native field for selection and moving by word, paragraph or document. */
export function pickerFieldStep(event: PickerKey, keymap: EffectiveKeymap, anchor?: HTMLElement | null) {
  if (event.ctrlKey) return pickerStep(event, { keymap, anchor });
  if (event.metaKey || event.altKey || event.shiftKey || event.defaultPrevented ||
      event.isComposing || event.keyCode === 229 || event.getModifierState?.('AltGraph')) return null;
  return event.key === 'ArrowDown' ? 'next' : event.key === 'ArrowUp' ? 'previous' : null;
}

export function pickerAliases(keymap?: EffectiveKeymap, allowShift = false): string | undefined {
  if (!(keymap?.isMac ?? detectMacPlatform())) return;
  const keys = allowShift ? ['N', 'P', 'Shift+N', 'Shift+P'] : ['N', 'P'];
  return keys.filter(key => !keymap?.byChord['Ctrl+' + key])
    .map(key => 'Control+' + key).join(' ') || undefined;
}
