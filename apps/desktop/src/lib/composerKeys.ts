import {
  ariaKeyshortcuts, chordFromEvent, detectMacPlatform, effectiveKeymap, formatChord, isComposerAction,
  type ComposerActionId, type EffectiveKeymap, type KeyEventLike,
} from './keymap';

export const defaultComposerKeys = effectiveKeymap({}, detectMacPlatform());

export type DirectSubmit = 'queue-fallback' | 'in-place';
export type QueueIntent = 'first' | 'in-place';

/** Only the focused prompt resolves these actions. Leave an explicit global
 * assignment alone. Swallow unmatched Enter locally so a removed binding
 * cannot fall through to the browser's form submit or newline handling. */
export function composerKey(
  event: KeyEventLike & { getModifierState?: (key: string) => boolean },
  map: EffectiveKeymap,
): ComposerActionId | 'unboundEnter' | null {
  if (event.isComposing || event.keyCode === 229 || event.key === 'Dead' ||
      event.key === 'Process' || event.key === 'Unidentified' || event.getModifierState?.('AltGraph')) return null;
  const chord = chordFromEvent(event, map.isMac);
  if (!chord) return null;
  const owner = map.byChord[chord];
  if (owner) return isComposerAction(owner) ? owner : null;
  if (!map.isMac && event.metaKey) return null;
  return event.key === 'Enter' ? 'unboundEnter' : null;
}

export function composerKeyHints({ bindings, isMac }: EffectiveKeymap, steer: boolean) {
  const send = [...bindings.composerSend, ...bindings.composerSendMod];
  const alternate = bindings.composerQueue;
  const newline = bindings.composerNewline;
  const first = bindings.composerQueueFirst;
  const stay = bindings.composerInPlace;
  const key = (list: readonly string[]) => list.length ? formatChord(list[0]!, isMac) : '';
  const phrase = (list: readonly string[], verb: string) => list.length ? key(list) + ' ' + verb : '';
  const join = (...parts: string[]) => parts.filter(Boolean).join(' · ');
  const busy = join(phrase(send, steer ? 'steers' : 'queues'), phrase(alternate, steer ? 'queues' : 'steers'),
    phrase(first, 'queues first'));
  return {
    aria: ariaKeyshortcuts([...send, ...alternate, ...newline, ...first, ...stay], isMac),
    sendAria: ariaKeyshortcuts([...send, ...stay], isMac),
    send: join('Send', key(send)),
    busy,
    busyTitle: join(steer ? 'Steer the running turn' : 'Queue follow-up', busy),
    promptIdle: join(phrase(send, 'sends'), phrase(newline, 'newline'),
      phrase(stay, 'sends in place'), phrase(first, 'sends at standard speed')),
    promptBusy: join(busy, phrase(newline, 'newline'), phrase(stay, 'keeps your place')),
  };
}
