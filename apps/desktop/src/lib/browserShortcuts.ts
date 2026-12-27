import type { BrowserControl, BrowserState } from '../contract';
import {
  ariaKeyshortcuts, chordFromEvent, fixedTabIndex, fixedZoomStep, formatChord,
  matchesFixedFindNext, matchesFixedFindPrevious, type EffectiveKeymap,
} from './keymap';

export function browserControl(state: BrowserState): BrowserControl | null {
  const { active_tab_id, navigation, sequence, url, page_open, loading } = state;
  if (!active_tab_id || navigation == null || !sequence) return null;
  return { tab_id: active_tab_id, navigation, sequence, url, page_open, loading };
}

// Reuse the shell's resolved bindings for shared actions. Only the specific
// default chords for New session, Focus composer and Rename are contextual.
// Other custom bindings on those actions must continue to reach the shell.
export function browserShortcuts({ isMac, bindings, byChord }: EffectiveKeymap) {
  // A local action must not steal a prefix or a continuation stroke from
  // a user-defined sequence on its way to the workspace key handler.
  const viewport = 'Mod+Shift+M';
  const keys = {
    find: bindings.findInSession,
    closeTab: bindings.closeTab,
    nextTab: bindings.nextTab,
    prevTab: bindings.prevTab,
    back: bindings.goBack,
    forward: bindings.goForward,
    newTab: bindings.newSession.filter((key) => key === 'Mod+T'),
    address: (isMac ? !byChord['Mod+L'] : byChord['Mod+L'] === 'focusComposer') ? ['Mod+L'] : [],
    viewport: Object.keys(byChord).some(binding => binding.split(' ').includes(viewport)) ? [] : [viewport],
    reload: [
      ...(isMac || byChord['Mod+R'] === 'renameSession' ? ['Mod+R'] : []),
      ...(!isMac && !byChord.F5 ? ['F5'] : []),
    ],
  };
  type Command = keyof typeof keys;
  const actions = new Map<string, Command>();
  for (const action of Object.keys(keys) as Command[]) {
    for (const chord of keys[action]) actions.set(chord, action);
  }

  function resolve(event: KeyboardEvent, findOpen: boolean) {
    const chord = chordFromEvent(event, isMac);
    if (!chord) return null;
    const command = actions.get(chord);
    if (command) return command;
    // Session Find owns these chords only in the transcript. Retain the
    // browser's own fixed defaults without importing custom session keys.
    const owner = byChord[chord];
    if (findOpen) {
      if ((!owner || owner === 'findNext') && (matchesFixedFindNext(event, isMac) || chord === 'F3')) return 'findNext';
      if ((!owner || owner === 'findPrevious') && (matchesFixedFindPrevious(event, isMac) || chord === 'Shift+F3')) return 'findPrevious';
    }
    if (owner) return null;
    const index = fixedTabIndex(event, isMac);
    if (index !== null) return index;
    const step = fixedZoomStep(event, isMac);
    return step === null ? null : step === 0 ? 'reset' : step > 0 ? 'in' : 'out';
  }

  return {
    resolve,
    aria: (action: Command) => ariaKeyshortcuts(keys[action], isMac),
    title: (action: Command, label: string) => keys[action].length
      ? label + ' · ' + formatChord(keys[action][0], isMac) : label,
  };
}

// Preserve text editing even when a user has assigned a common clipboard
// or caret key to an unrelated global command. Stop bubbling in that case,
// while leaving the browser's native edit operation available.
export function browserEditingKey(event: KeyboardEvent, isMac: boolean) {
  const key = event.key.toLowerCase();
  if (event.altKey && event.ctrlKey && key.length === 1) return true;
  if ((event.ctrlKey || event.metaKey) && !event.altKey && /^[acvxyz]$/.test(key)) return true;
  if (isMac && event.ctrlKey && !event.altKey && !event.metaKey && /^[abdefhknptu]$/.test(key)) return true;
  if (event.ctrlKey && event.altKey && !event.metaKey && !isMac) return false;
  return /^(?:arrowleft|arrowright|arrowup|arrowdown|home|end|delete|backspace|insert)$/.test(key) &&
    !(event.altKey && (event.ctrlKey || event.metaKey));
}

/** Reveal the full tab including its close button, without scrolling the
 * transcript or any ancestor of the horizontal strip. */
export function revealBrowserTab(strip: HTMLElement | null, id: string | null, focus = false) {
  if (!strip || !id) return;
  const button = Array.from(strip.querySelectorAll<HTMLButtonElement>('[data-browser-tab]'))
    .find((item) => item.dataset.browserTab === id);
  if (!button) return;
  if (focus) button.focus({ preventScroll: true });
  if (!strip.offsetWidth || strip.scrollWidth <= strip.clientWidth) return;
  const bounds = strip.getBoundingClientRect();
  const tab = (button.parentElement ?? button).getBoundingClientRect();
  const scale = bounds.width / strip.offsetWidth;
  if (!scale) return;
  if (tab.left < bounds.left) strip.scrollLeft -= (bounds.left - tab.left) / scale;
  else if (tab.right > bounds.right) strip.scrollLeft += (tab.right - bounds.right) / scale;
}
