import { chordFromEvent, fixedTabIndex, type EffectiveKeymap } from './keymap';

/** Only for the tab buttons. An absent numbered position is still handled
 * by the strip. The terminal input and name editor never call this resolver. */
export function terminalTabIndex(
  event: KeyboardEvent, keymap: EffectiveKeymap, active: number, count: number,
): number | null {
  if (event.defaultPrevented || event.isComposing || event.keyCode === 229 || event.getModifierState?.('AltGraph') ||
      /^(Dead|Process|Unidentified|Compose|AltGraph)$/.test(event.key) ||
      (!keymap.isMac && event.ctrlKey && event.altKey && event.key.length === 1)) return null;
  const position = fixedTabIndex(event, keymap.isMac);
  if (position !== null) return position === 8 ? count - 1 : position;
  const chord = chordFromEvent(event, keymap.isMac);
  if (!chord) return null;
  const action = keymap.byChord[chord];
  const bracket = chord === 'Mod+Shift+[' ? 'prevTab' : chord === 'Mod+Shift+]' ? 'nextTab' : null;
  const alias = bracket && keymap.bindings[bracket].length &&
    !Object.keys(keymap.byChord).some(binding => binding.split(' ').includes(chord)) ? bracket : null;
  const step = action ?? alias;
  if (step !== 'nextTab' && step !== 'prevTab') return null;
  return active < 0 || count < 1 ? -1 : (active + count + (step === 'nextTab' ? 1 : -1)) % count;
}

export function terminalTabShortcuts(index: number, count: number, keymap?: EffectiveKeymap) {
  const fixed = 'F2 Alt+ArrowLeft Alt+ArrowRight';
  if (!keymap) return fixed;
  const mod = keymap.isMac ? 'Meta' : 'Control';
  return fixed + (index < 8 ? ` ${mod}+${index + 1}` : '') + (index === count - 1 ? ` ${mod}+9` : '');
}
