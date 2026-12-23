import {
  chordFromEvent, formatChord, type EffectiveKeymap, type KeyEventLike, type KeymapActionId,
} from './keymap';

export const TERMINAL_LEADER_TIMEOUT_MS = 3500;

// Navigation only. Resolving against the user's current bindings must never
// authorize a prompt, paste, PTY exit, shell command, edit or permission change.
const NAVIGATION = [
  'commandPalette', 'searchCommands', 'openProject', 'selectProject', 'quickOpen', 'toggleFiles',
  'toggleReview', 'toggleSidebar', 'openSettings', 'searchSessions', 'focusComposer',
  'toggleTerminal', 'findInSession', 'nextTab', 'prevTab',
] as const satisfies readonly KeymapActionId[];

export type TerminalNavigation = typeof NAVIGATION[number];
export type LeaderAppAction = Exclude<TerminalNavigation, 'findInSession' | 'nextTab' | 'prevTab'>;

export interface TerminalLeaderConfig {
  keymap: EffectiveKeymap;
  /** Checked against current session and overlays before arming and dispatch. */
  available: () => boolean;
  run: (action: LeaderAppAction) => void;
}

type Decision =
  | { kind: 'pass' | 'arm' | 'cancel' | 'ignoreRepeat' | 'sendKey' | 'unmatched' | 'abort' | 'region' }
  | { kind: 'navigate'; action: TerminalNavigation };

/** Interpret only a key from the active, focused terminal's input surface. */
export function terminalLeaderDecision(
  event: KeyEventLike & { repeat?: boolean; altGraph?: boolean },
  keymap: EffectiveKeymap,
  armed: boolean,
): Decision {
  const leader = keymap.bindings.terminalLeader[0];
  const { isMac } = keymap;
  if (!leader || event.isComposing || event.keyCode === 229 || event.altGraph ||
      /^(Dead|Process|Unidentified|Compose|AltGraph)$/.test(event.key) ||
      (!isMac && event.ctrlKey && event.altKey && event.key.length === 1)) {
    return { kind: armed ? 'abort' : 'pass' };
  }
  const chord = chordFromEvent(event, isMac);
  if (chord === leader) {
    if (event.repeat) return { kind: 'ignoreRepeat' };
    return { kind: armed ? 'sendKey' : 'arm' };
  }
  if (!armed || /^(Shift|Control|Alt|Meta)$/.test(event.key)) return { kind: 'pass' };
  if (!chord) return { kind: 'abort' };
  if (event.repeat) return { kind: 'ignoreRepeat' };
  if (event.key === 'Escape') return { kind: 'cancel' };

  // An explicit chord always wins. As in OpenCode, a bare key also tries
  // the platform modifier, then physical Control on macOS. Stop at the first
  // binding even when it belongs to a command that the terminal cannot run.
  const candidates = [chord];
  if (!(event.ctrlKey || event.metaKey || event.altKey)) {
    candidates.push('Mod+' + chord);
    if (isMac) candidates.push('Ctrl+' + chord);
  }
  for (const key of candidates) {
    const id = keymap.byChord[key];
    if (!id) continue;
    const action = NAVIGATION.find((name) => name === id);
    return action ? { kind: 'navigate', action } : { kind: 'unmatched' };
  }
  if (chord === 'F6' || chord === 'Shift+F6') return { kind: 'region' };
  return { kind: 'unmatched' };
}

/** Keep unmodified F6 reachable. If the user assigned either it or its
 * Ctrl+F6 alternative, leave forward navigation off in the PTY. */
export function terminalFocusBindings(map: EffectiveKeymap) {
  const leader = map.bindings.terminalLeader[0];
  const ctrl = map.isMac ? 'Ctrl+F6' : 'Mod+F6';
  const free = (shiftKey: boolean) => leader
    ? terminalLeaderDecision({ key: 'F6', shiftKey }, map, true).kind === 'region'
    : !map.byChord[shiftKey ? 'Shift+F6' : 'F6'];
  const forward = free(false) && (!!leader || !map.byChord[ctrl]);
  const reverse = free(true);
  // A user may have given plain F6 to a terminal-local action. In leader
  // mode Windows assigns Find to the prefix, while macOS keeps direct Find.
  const bound = map.byChord.F6;
  const direct = bound === 'toggleTerminal' || bound === 'newTerminal' ||
    (bound === 'findInSession' && (!leader || map.isMac));
  const shell = !map.byChord[ctrl] && ((!leader && forward) || direct);
  if (!forward && !reverse && !shell) return;
  const directions = [forward && 'F6', reverse && 'Shift+F6'].filter((key): key is string => !!key);
  const prefix = leader ? formatChord(leader, map.isMac) + ' then ' : '';
  const focus = directions.map(key => prefix + formatChord(key, map.isMac) +
    (key === 'F6' ? ' moves to the next region.' : ' moves to the previous region.')).join(' ');
  const shellHint = shell ? 'Ctrl+F6 sends F6 to the terminal.'
    : direct ? '' : 'F6 goes directly to the terminal.';
  return {
    leader, forward, reverse, shell,
    chords: [...(leader ? [leader] : directions), ...(shell ? [ctrl] : [])],
    hint: [focus, shellHint].filter(Boolean).join(' '), shellHint,
  };
}

export function terminalLeaderHints(map: EffectiveKeymap, regions = false) {
  const commands: [KeymapActionId, string][] = [
    ['terminalLeader', 'Send key'], ['commandPalette', 'Palette'], ['quickOpen', 'Quick Open'],
    ['findInSession', 'Find'], ['toggleTerminal', 'Hide terminal'],
  ];
  const commandsAndKeys = commands.flatMap(([id, label]) => {
    const chord = map.bindings[id][0];
    if (!chord) return [];
    const key = id !== 'terminalLeader' && /^Mod\+(?:Shift\+)?[A-Z]$/.test(chord)
      ? chord.slice(4) : chord;
    return [{ key: formatChord(key, map.isMac), label }];
  });
  const focus = regions && terminalFocusBindings(map);
  if (focus && focus.forward) commandsAndKeys.push({ key: 'F6', label: 'Next region' });
  if (focus && focus.reverse) commandsAndKeys.push({ key: formatChord('Shift+F6', map.isMac), label: 'Previous region' });
  return commandsAndKeys.concat({ key: 'Esc', label: 'Cancel' });
}
