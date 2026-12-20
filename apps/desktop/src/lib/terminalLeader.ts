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
  | { kind: 'pass' | 'arm' | 'cancel' | 'ignoreRepeat' | 'sendKey' | 'unmatched' | 'abort' }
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
  return { kind: 'unmatched' };
}

export function terminalLeaderHints(map: EffectiveKeymap) {
  const commands: [KeymapActionId, string][] = [
    ['terminalLeader', 'Send key'], ['commandPalette', 'Palette'], ['quickOpen', 'Quick Open'],
    ['findInSession', 'Find'], ['toggleTerminal', 'Hide terminal'],
  ];
  return commands.flatMap(([id, label]) => {
    const chord = map.bindings[id][0];
    if (!chord) return [];
    const key = id !== 'terminalLeader' && /^Mod\+(?:Shift\+)?[A-Z]$/.test(chord)
      ? chord.slice(4) : chord;
    return [{ key: formatChord(key, map.isMac), label }];
  }).concat({ key: 'Esc', label: 'Cancel' });
}
