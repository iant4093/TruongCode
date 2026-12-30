import {
  defaultBindings, effectiveKeymap, formatChord, isComposerAction, keymapAction,
  KEYMAP_ACTIONS, MAX_CHORDS_PER_ACTION, sanitizeKeymapOverrides,
  type ComposerActionId, type EffectiveKeymap, type KeymapOverrides,
} from './keymap';

export type EnterLayout = 'TruongCode' | 'OpenCode';
type EnterKeys = Record<ComposerActionId, string[]>;
const actions = KEYMAP_ACTIONS.map(action => action.id).filter(isComposerAction);
const isEnter = (key: string) => key === 'Enter' || key.endsWith('+Enter');

function openCodeKeys(mac: boolean): EnterKeys {
  return {
    composerSend: ['Enter'],
    composerSendMod: [],
    composerNewline: mac ? ['Shift+Enter', 'Alt+Shift+Enter'] : ['Shift+Enter'],
    composerQueue: ['Mod+Enter', 'Mod+Shift+Enter'],
    composerQueueFirst: ['Alt+Enter'],
    composerInPlace: [mac ? 'Ctrl+Enter' : 'Alt+Shift+Enter'],
  };
}

function keys(layout: EnterLayout, mac: boolean, id: ComposerActionId) {
  return layout === 'OpenCode' ? openCodeKeys(mac)[id] : defaultBindings(id, mac).filter(isEnter);
}

export function currentEnterLayout(map: EffectiveKeymap): EnterLayout | 'Custom' {
  for (const layout of ['TruongCode', 'OpenCode'] as const) {
    if (actions.every(id => {
      const wanted = keys(layout, map.isMac, id);
      const used = map.bindings[id].filter(isEnter);
      return used.length === wanted.length && used.every(key => wanted.includes(key));
    })) return layout;
  }
  return 'Custom';
}

export interface EnterReview {
  readonly layout: EnterLayout;
  readonly stamp: string;
  readonly changes: { chord: string; from: string; to: string }[];
}

type Preview = { error: string } | { review: EnterReview; next: KeymapOverrides };

// Only the Enter family in the focused composer is in scope. Build a complete
// candidate first so two actions can swap keys without a transient unbind.
function plan(overrides: KeymapOverrides, mac: boolean, layout: EnterLayout): Preview {
  const before = effectiveKeymap(overrides, mac);
  const candidate = { ...overrides };
  const chords = new Set<string>();
  for (const id of actions) {
    const current = before.bindings[id];
    const desired = keys(layout, mac, id);
    const remaining = [...desired];
    const assigned = current.flatMap(key => isEnter(key) ? remaining.splice(0, 1) : [key]);
    assigned.push(...remaining);
    if (assigned.length > MAX_CHORDS_PER_ACTION) {
      return { error: 'Remove a shortcut from “' + keymapAction(id).label + '” to make room.' };
    }
    for (const key of desired) {
      const owner = before.byChord[key];
      if (owner && !isComposerAction(owner)) {
        return { error: formatChord(key, mac) + ' is already used by “' + keymapAction(owner).label + '”.' };
      }
      chords.add(key);
    }
    for (const key of current) if (isEnter(key)) chords.add(key);
    candidate[id] = assigned;
  }

  // The persisted keymap must resolve exactly as reviewed, including existing
  // global bindings, sequences and alternate composer keys.
  const next = sanitizeKeymapOverrides(candidate, mac);
  const after = effectiveKeymap(next, mac);
  for (const { id } of KEYMAP_ACTIONS) {
    const expected = isComposerAction(id) ? candidate[id]! : before.bindings[id];
    const actual = after.bindings[id];
    if (expected.length !== actual.length || expected.some((key, i) => key !== actual[i])) {
      return { error: 'Check the shortcuts for “' + keymapAction(id).label + '” before switching.' };
    }
  }
  const label = (map: EffectiveKeymap, key: string) => {
    const id = map.byChord[key];
    return id ? keymapAction(id).label : 'Unbound';
  };
  const changes = [...chords].filter(key => before.byChord[key] !== after.byChord[key]).map(key => ({
    chord: formatChord(key, mac), from: label(before, key), to: label(after, key),
  }));
  const stamp = JSON.stringify([mac, layout, before.bindings, after.bindings]);
  return { review: { layout, stamp, changes }, next };
}

export function reviewEnterLayout(overrides: KeymapOverrides, mac: boolean, layout: EnterLayout): EnterReview | string {
  const result = plan(overrides, mac, layout);
  return 'error' in result ? result.error : result.review;
}

export function confirmEnterLayout(overrides: KeymapOverrides, mac: boolean, review: EnterReview): KeymapOverrides | null {
  const fresh = plan(overrides, mac, review.layout);
  return 'review' in fresh && fresh.review.stamp === review.stamp && fresh.review.changes.length
    ? fresh.next : null;
}
