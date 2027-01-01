import { useLayoutEffect, useMemo, useRef, useState } from 'react';
import { formatChord, type EffectiveKeymap, type KeymapActionId } from '../lib/keymap';
import {
  beginSequence, blockedOverlay, continuationHints, indexSequences, matchingRoutes,
  sequenceAnchor, shortcutStroke, type PendingSequence,
} from '../lib/shortcutSequence';
import { PREFS_STORAGE_KEY } from '../lib/preferences';

/** A first stroke must survive the focused control's ordinary key handler.
 * Once armed, intercept only matches and the visible cancel / undo keys.
 * Mismatches continue as the original native event, without synthetic replay. */
export function useShortcutSequence(
  keymap: EffectiveKeymap,
  owner: () => string | null,
  dispatch: (event: KeyboardEvent, action: KeymapActionId) => void,
  anchorFor: typeof sequenceAnchor = sequenceAnchor,
) {
  const index = useMemo(() => indexSequences(keymap), [keymap]);
  const [shown, show] = useState<PendingSequence | null>(null);
  const active = useRef<PendingSequence | null>(null);
  const composing = useRef(false);
  const passed = useMemo(() => new WeakSet<KeyboardEvent>(), []);
  const host = useRef({ owner, dispatch, anchorFor });
  const change = (next: PendingSequence | null) => {
    active.current = next;
    show(next);
  };
  function cancel() {
    if (active.current) change(null);
  }

  useLayoutEffect(() => {
    host.current = { owner, dispatch, anchorFor };
    const pending = active.current;
    if (pending && (owner() !== pending.owner || document.activeElement !== pending.anchor)) cancel();
  });

  useLayoutEffect(() => {
    if (!index.size) return;
    let held: string | null = null;
    const stop = (event: KeyboardEvent) => {
      event.preventDefault();
      event.stopPropagation();
    };
    const reset = () => {
      held = null;
      composing.current = false;
      cancel();
    };
    const onComposition = () => {
      composing.current = true;
      cancel();
    };
    const onStorage = (event: StorageEvent) => {
      if (event.key === null || event.key === PREFS_STORAGE_KEY) cancel();
    };
    const onKeyUp = (event: KeyboardEvent) => {
      if (!['Shift', 'Control', 'Alt', 'Meta'].includes(event.key)) held = null;
    };
    const onKeyDown = (event: KeyboardEvent) => {
      const current = active.current;
      if (!current && !held) return;
      if (event.defaultPrevented || composing.current || event.isComposing || event.keyCode === 229 ||
          event.getModifierState?.('AltGraph')) {
        cancel();
        return;
      }
      if (/^(Shift|Control|Alt|Meta)$/.test(event.key)) return;
      const stroke = shortcutStroke(event, keymap.isMac);
      if (event.repeat && stroke && (held === stroke || current?.strokes.at(-1) === stroke)) return stop(event);
      held = null;
      if (!current) return;
      passed.add(event);
      if (host.current.owner() !== current.owner || host.current.anchorFor(event) !== current.anchor) return cancel();
      if (stroke === 'Escape' || stroke === 'Backspace') {
        stop(event);
        held = stroke;
        if (event.repeat) return;
        if (stroke === 'Backspace' && current.strokes.length > 1) {
          change({ ...current, strokes: current.strokes.slice(0, -1) });
        } else cancel();
        return;
      }
      if (!stroke || event.repeat) return cancel();
      const next = { ...current, strokes: [...current.strokes, stroke] };
      const routes = matchingRoutes(next);
      if (!routes.length) return cancel();
      held = stroke;
      if (routes[0].strokes.length === next.strokes.length) {
        cancel();
        // Use the same navigation handler and its latest owner guards.
        host.current.dispatch(event, routes[0].action);
      } else change(next);
      stop(event);
    };

    window.addEventListener('keydown', onKeyDown, true);
    window.addEventListener('keyup', onKeyUp, true);
    window.addEventListener('compositionstart', onComposition, true);
    window.addEventListener('compositionend', reset, true);
    window.addEventListener('blur', reset);
    window.addEventListener('storage', onStorage);
    document.addEventListener('visibilitychange', reset);
    document.addEventListener('focusout', cancel, true);
    document.addEventListener('pointerdown', cancel, true);
    document.addEventListener('beforeinput', cancel, true);
    document.addEventListener('paste', cancel, true);
    return () => {
      reset();
      window.removeEventListener('keydown', onKeyDown, true);
      window.removeEventListener('keyup', onKeyUp, true);
      window.removeEventListener('compositionstart', onComposition, true);
      window.removeEventListener('compositionend', reset, true);
      window.removeEventListener('blur', reset);
      window.removeEventListener('storage', onStorage);
      document.removeEventListener('visibilitychange', reset);
      document.removeEventListener('focusout', cancel, true);
      document.removeEventListener('pointerdown', cancel, true);
      document.removeEventListener('beforeinput', cancel, true);
      document.removeEventListener('paste', cancel, true);
    };
  }, [index, keymap.isMac, passed]);

  useLayoutEffect(() => {
    if (!shown) return;
    const observer = new MutationObserver((changes) => {
      if (!shown.anchor.isConnected || changes.some(change => [...change.addedNodes].some(node =>
        node instanceof Element && (node.matches(blockedOverlay) || node.querySelector(blockedOverlay))))) cancel();
    });
    observer.observe(document.body, { childList: true, subtree: true });
    return () => observer.disconnect();
  }, [shown]);

  function begin(event: KeyboardEvent, current: EffectiveKeymap) {
    if (!index.size || current !== keymap || composing.current || passed.has(event) || event.repeat ||
        (!event.ctrlKey && !event.metaKey && !/^F[1-9]$/.test(event.key))) return false;
    const stroke = shortcutStroke(event, keymap.isMac);
    const routes = stroke && index.get(stroke);
    if (!routes) return false;
    const scope = owner();
    const anchor = scope && anchorFor(event);
    if (!scope || !anchor) return false;
    const pending = beginSequence(routes, scope, anchor);
    if (!pending) return false;
    event.preventDefault();
    change(pending);
    return true;
  }

  return { begin, hint: shown && <ShortcutSequenceHint pending={shown} isMac={keymap.isMac} /> };
}

function ShortcutSequenceHint({ pending, isMac }: { pending: PendingSequence; isMac: boolean }) {
  const hints = continuationHints(pending);
  return (
    <div className="shortcut-sequence-hint" role="status" aria-atomic="true" style={{ bottom: pending.bottom }}>
      <div><strong>{formatChord(pending.strokes.join(' '), isMac)}</strong> · Next key</div>
      {hints.slice(0, 5).map(([stroke, name]) =>
        <div key={stroke}><kbd>{formatChord(stroke, isMac)}</kbd> {name}</div>)}
      {hints.length > 5 && (
        <div>More keys {hints.slice(5).map(([stroke, name], index) => (
          <span key={stroke}>{index > 0 && ' · '}{formatChord(stroke, isMac)}<span className="sr-only"> {name}</span></span>
        ))}</div>
      )}
      <div><kbd>Esc</kbd> Cancel · <kbd>Backspace</kbd> Undo key</div>
    </div>
  );
}
