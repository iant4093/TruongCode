import {
  KEYMAP_ACTIONS, applyKeymapChord, canonicalChord, canonicalSequence, effectiveKeymap, formatChord,
  keymapAction, removeKeymapChord, sanitizeKeymapOverrides, validateChordForBinding,
  type KeymapActionId, type KeymapOverrides,
} from './keymap';

// Keep this narrower than the recorder. A move must never hand a key to
// a prompt, terminal, permission, attachment, configuration or model action.
// Future actions and arbitrary custom chords aren't eligible by default.
const MOVE_ACTIONS = new Set<KeymapActionId>([
  'commandPalette', 'searchCommands', 'quickOpen', 'toggleFiles', 'toggleReview',
  'toggleHome', 'toggleSidebar', 'openProject', 'selectProject', 'searchSessions',
  'jumpMessage', 'previousMessage', 'nextMessage', 'focusComposer',
]);
const MOVE_KEYS = new Set([
  'Mod+K', 'Mod+Shift+P', 'Mod+Shift+K', 'Mod+P', 'Mod+\\', 'Mod+B',
  'Mod+Shift+B', 'Mod+O', 'Mod+Shift+O', 'Mod+Shift+F', 'Mod+Shift+J',
  'F2', 'F3', 'F4', 'F8', 'F9',
]);

export interface ShortcutMove {
  readonly source: KeymapActionId;
  readonly target: KeymapActionId;
  readonly chord: string;
  readonly slot: number | null;
  readonly description: string;
  readonly stamp: string;
}

function plan(
  overrides: KeymapOverrides,
  target: KeymapActionId,
  input: string,
  slot: number | null,
  isMac: boolean,
): { move: ShortcutMove; next: KeymapOverrides } | null {
  const sequence = canonicalSequence(input, isMac);
  const chord = sequence ?? canonicalChord(input, isMac);
  if (!chord || !MOVE_ACTIONS.has(target) ||
      (!sequence && (!MOVE_KEYS.has(chord) || validateChordForBinding(chord, isMac, target) !== null))) return null;
  const before = effectiveKeymap(overrides, isMac);
  const source = before.byChord[chord];
  if (!source || source === target || !MOVE_ACTIONS.has(source)) return null;

  const current = before.bindings[target];
  if (slot !== null && (!Number.isInteger(slot) ||
      (!MOVE_KEYS.has(current[slot]) && !canonicalSequence(current[slot], isMac)))) return null;
  const unbound = removeKeymapChord(overrides, source, before.bindings[source].indexOf(chord), isMac);
  if (!unbound.ok) return null;
  const assigned = applyKeymapChord(unbound.overrides, target, chord, slot, isMac);
  if (!assigned.ok) return null;

  // Verify the actual load path too. Reviving a displaced default, dropping
  // any alternative, or touching a third action makes this move ineligible.
  const kept = before.bindings[source].filter((key) => key !== chord);
  const wanted = [...current];
  wanted[slot ?? wanted.length] = chord;
  const next = sanitizeKeymapOverrides(assigned.overrides, isMac);
  const after = effectiveKeymap(next, isMac);
  for (const { id } of KEYMAP_ACTIONS) {
    const expected = id === source ? kept : id === target ? wanted : before.bindings[id];
    const actual = after.bindings[id];
    if (actual.length !== expected.length || actual.some((key, i) => key !== expected[i])) return null;
  }
  const owner = keymapAction(source).label;
  const label = (key: string) => formatChord(key, isMac);
  const change = slot === null ? '' : ' in place of ' + label(current[slot]);
  const remaining = kept.length ? 'keeps ' + kept.map(label).join(' and ') : 'will have no shortcut';
  const description = label(chord) + ' is already used by “' + owner + '”. Move it to “' +
    keymapAction(target).label + '”' + change + '? “' + owner + '” ' + remaining + '.';
  const stamp = JSON.stringify([isMac, before.bindings, source, target, chord, slot]);
  return { move: { source, target, chord, slot, description, stamp }, next };
}

/** Compute a read-only review. No intermediate unbinding reaches settings. */
export function previewShortcutMove(
  overrides: KeymapOverrides,
  target: KeymapActionId,
  chord: string,
  slot: number | null,
  isMac: boolean,
): ShortcutMove | null {
  return plan(overrides, target, chord, slot, isMac)?.move ?? null;
}

/** Recompute from current bindings after explicit confirmation. */
export function confirmShortcutMove(
  overrides: KeymapOverrides,
  review: ShortcutMove,
  isMac: boolean,
): KeymapOverrides | null {
  const fresh = plan(overrides, review.target, review.chord, review.slot, isMac);
  return fresh && fresh.move.stamp === review.stamp && fresh.move.source === review.source
    ? fresh.next : null;
}
