import {
  ariaKeyshortcutsForChord,
  canonicalChord,
  canonicalSequence,
  chordFromEvent,
  type KeyEventLike,
  type KeymapGroupRows,
  type KeymapRow,
} from './keymap';

export type ShortcutFilter = { text: string } | { chord: string };

function asChord(text: string, isMac: boolean): string | null {
  // Labels can use Mac keycaps, Control+Shift+K or Ctrl Shift K.
  const expanded = text
    .replace(/\s*\+\s*/g, '+')
    .replace(/⌘/g, 'Cmd+').replace(/⇧/g, 'Shift+')
    .replace(/⌃/g, 'Ctrl+').replace(/⌥/g, 'Alt+')
    .replace(/\b(cmd|command|ctrl|control|alt|opt|option|meta|shift|mod)\s+(?!\+)/gi, '$1+');
  return canonicalSequence(expanded, isMac) ?? canonicalChord(expanded, isMac);
}

function bindingsFor(row: KeymapRow, isMac: boolean): string[] {
  if (row.kind === 'action') return row.bindings;
  if (row.id === 'tabDigits') return Array.from({ length: 9 }, (_, i) => 'Mod+' + (i + 1));
  // Include equivalent ways to invoke a fixed command that aren't all
  // printed on the compact keycap, e.g. + and = both zoom in.
  const bindings = row.keys.map((key) => asChord(key, isMac)).filter((key) => key !== null);
  if (row.id === 'zoom') bindings.push('Mod+Shift+=', 'Mod+Shift+-');
  if (row.id === 'findNextPrev') {
    bindings.push('Enter', 'Shift+Enter');
    if (isMac) bindings.push('Ctrl+G', 'Ctrl+Shift+G');
  }
  return bindings;
}

/** Resolve against current bindings, including fixed shortcuts and the
 * terminal-only leader. Never look up stale defaults for unbound commands. */
export function filterShortcutGroups(
  groups: KeymapGroupRows[],
  query: ShortcutFilter,
  isMac: boolean,
): KeymapGroupRows[] {
  const text = 'text' in query ? query.text.trim().toLowerCase() : '';
  if (!text && 'text' in query) return groups;
  const chord = 'chord' in query ? query.chord :
    /[+⌘⇧⌃⌥\s]/.test(text) ? asChord(text, isMac) : null;
  const words = text.split(/\s+/);
  return groups.flatMap((group) => {
    const rows = group.rows.filter((row) => {
      const bindings = bindingsFor(row, isMac);
      if (chord) return bindings.some(binding => binding === chord || binding.startsWith(chord + ' '));
      const { label, description } = row.kind === 'action' ? row.action : row;
      const status = row.kind === 'fixed' ? 'fixed' : [
        row.changed ? 'custom' : 'default',
        row.bindings.some(key => key.includes(' ')) ? 'sequence' : '',
        !row.bindings.length ? 'unbound not bound unassigned' : '',
        row.action.id === 'terminalLeader' ? 'prefix' : '',
      ].join(' ');
      const terms = [
        group.title, label, description, status, ...row.keys, ...bindings,
        ...bindings.map((key) => ariaKeyshortcutsForChord(key, isMac)),
      ].join(' ').toLowerCase();
      return words.every((word) => terms.includes(word));
    });
    return rows.length ? [{ ...group, rows }] : [];
  });
}

type CaptureResult =
  | { kind: 'pass' | 'cancel' | 'clear' | 'wait' | 'unsupported' }
  | { kind: 'found'; chord: string };

/** Called on the focused search field only, after the user clicks Find by key.
 * No typing history, modifier state or unmodified letters are retained. */
export function shortcutSearchKey(
  event: KeyEventLike & { repeat?: boolean; altGraph?: boolean },
  isMac: boolean,
): CaptureResult {
  const { key, ctrlKey, altKey, metaKey, shiftKey } = event;
  const plain = !ctrlKey && !metaKey && !altKey;
  // Preserve IMEs, AltGr, VoiceOver commands and OS accessibility/navigation.
  if (event.isComposing || event.keyCode === 229 || event.altGraph ||
      /^(Dead|Process|Unidentified|Compose|AltGraph|CapsLock|Insert)$/.test(key) ||
      (ctrlKey && altKey) || (!isMac && metaKey) ||
      (key === 'Tab' && (!ctrlKey || metaKey || altKey)) ||
      (altKey && key === 'F4') || (isMac && metaKey && /^(q|h|m| )$/i.test(key))) {
    return { kind: 'pass' };
  }
  if (event.repeat || /^(Shift|Control|Alt|Meta)$/.test(key)) return { kind: 'wait' };
  if (key === 'Escape') return { kind: 'cancel' };
  if (plain && !shiftKey && (key === 'Backspace' || key === 'Delete')) return { kind: 'clear' };
  if (plain && key.length === 1 && !['/', '@'].includes(key)) return { kind: 'unsupported' };
  const chord = plain && key === '@' ? canonicalChord(key, isMac) : chordFromEvent(event, isMac);
  return chord ? { kind: 'found', chord } : { kind: 'unsupported' };
}
