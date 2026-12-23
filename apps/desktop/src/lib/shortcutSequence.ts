import {
  canBindSequence, chordFromEvent, keymapAction, type EffectiveKeymap, type KeymapActionId,
} from './keymap';

export interface ShortcutRoute {
  action: KeymapActionId;
  strokes: string[];
}

// These commands deliberately leave text-field navigation to the editor.
// Keep them out of the hint list as well as the dispatch path there.
const outsideFields = new Set<KeymapActionId>([
  'jumpMessage', 'previousMessage', 'nextMessage', 'previousSession', 'nextSession', 'workerSessions', 'parentSession',
]);

export function indexSequences(keymap: EffectiveKeymap) {
  const index = new Map<string, ShortcutRoute[]>();
  for (const [binding, action] of Object.entries(keymap.byChord)) {
    if (!binding.includes(' ') || !canBindSequence(action)) continue;
    const strokes = binding.split(' ');
    const bucket = index.get(strokes[0]) ?? [];
    bucket.push({ action, strokes });
    index.set(strokes[0], bucket);
  }
  return index;
}

export function shortcutStroke(event: KeyboardEvent, isMac: boolean): string | null {
  if (event.isComposing || event.keyCode === 229 || event.altKey || event.getModifierState?.('AltGraph') ||
      /^(Dead|Process|Unidentified|Compose|AltGraph)$/.test(event.key)) return null;
  return chordFromEvent(event, isMac);
}

export const blockedOverlay = '[aria-modal="true"],[role="menu"],.composer-popup,.plus-menu,' +
  '.composer-access-menu,.dropdown-menu,.prompt-history,.context-menu';

export function sequenceAnchor(event?: KeyboardEvent): HTMLElement | null {
  const focus = document.activeElement;
  if (document.visibilityState === 'hidden' || !(focus instanceof HTMLElement) || !focus.isConnected ||
      (event?.target instanceof Element && event.target !== focus) ||
      focus.closest('[hidden],[inert],[aria-hidden="true"],[role="dialog"],[role="alertdialog"],' +
        '.terminal-panel,.xterm,.browser-panel,.cm-editor,.monaco-editor,iframe,webview') ||
      document.querySelector(blockedOverlay)) return null;
  if (!focus.matches('textarea.composer-input:enabled:not([readonly])') &&
      (focus.isContentEditable || focus.closest('input,textarea,select,[contenteditable],[role="textbox"],' +
        '[role="combobox"],[role="searchbox"]'))) return null;
  return focus;
}

export interface PendingSequence {
  owner: string;
  anchor: HTMLElement;
  strokes: string[];
  routes: ShortcutRoute[];
  bottom?: string;
}

export function beginSequence(routes: ShortcutRoute[], owner: string, anchor: HTMLElement): PendingSequence | null {
  const active = anchor.matches('textarea') ? routes.filter(route => !outsideFields.has(route.action)) : routes;
  if (!active.length) return null;
  // Keep a focused draft and its selection visible, even in a narrow window.
  const top = anchor.closest('.composer-card')?.getBoundingClientRect().top;
  const bottom = top && window.innerHeight > 0
    ? `clamp(14px, calc(${100 - 100 * top / window.innerHeight}% + 8px), calc(100% - 218px))` : undefined;
  return { owner, anchor, strokes: [active[0].strokes[0]], routes: active, bottom };
}

export function matchingRoutes(pending: PendingSequence): ShortcutRoute[] {
  return pending.routes.filter(route => pending.strokes.every((stroke, index) => route.strokes[index] === stroke));
}

export function continuationHints(pending: PendingSequence) {
  const hints = new Map<string, string>();
  for (const route of matchingRoutes(pending)) {
    const stroke = route.strokes[pending.strokes.length];
    hints.set(stroke, route.strokes.length === pending.strokes.length + 1 ? keymapAction(route.action).label : 'Continue…');
  }
  return [...hints];
}
