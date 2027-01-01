import { chordFromEvent, fixedTabIndex, paneTabAlias, type EffectiveKeymap } from './keymap';

function tabStep(chord: string, keymap: EffectiveKeymap) {
  const action = keymap.byChord[chord] ?? paneTabAlias(chord, keymap);
  return action === 'nextTab' ? 1 : action === 'prevTab' ? -1 : null;
}

/** Inside a shell only the pane-specific bracket chords can switch tabs.
 * Keep normal application shortcuts, layout text and leader mode out of it. */
export function terminalPaneStep(event: KeyboardEvent, keymap: EffectiveKeymap) {
  if (event.defaultPrevented || !event.shiftKey || event.altKey || event.getModifierState?.('AltGraph') ||
      keymap.bindings.terminalLeader.length || !['[', ']', '{', '}'].includes(event.key)) return null;
  const chord = chordFromEvent(event, keymap.isMac);
  if (chord !== 'Mod+Shift+[' && chord !== 'Mod+Shift+]') return null;
  return tabStep(chord, keymap);
}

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
  const step = tabStep(chord, keymap);
  if (!step) return null;
  return active < 0 || count < 1 ? -1 : (active + count + step) % count;
}

export function terminalTabShortcuts(index: number, count: number, keymap?: EffectiveKeymap) {
  const fixed = 'F2 Alt+ArrowLeft Alt+ArrowRight';
  if (!keymap) return fixed;
  const mod = keymap.isMac ? 'Meta' : 'Control';
  return fixed + (index < 8 ? ` ${mod}+${index + 1}` : '') + (index === count - 1 ? ` ${mod}+9` : '');
}
