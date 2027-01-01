// T39 editable keybindings: action registry, chord parsing/capture/formatting,
// reserved + conflict validation, effective keymap merge/override/unbind/reset,
// dispatch matching, fixed-key helpers and the Settings → Shortcuts display
// model. Pure functions; no DOM or Tauri required.
import { describe, expect, it } from 'vitest';
import {
  KEYMAP_ACTIONS,
  KEYMAP_GROUPS,
  MAX_CHORDS_PER_ACTION,
  actionIsCustomized,
  applyKeymapChord,
  ariaKeyshortcuts,
  ariaKeyshortcutsForAction,
  ariaKeyshortcutsForChord,
  canonicalChord,
  captionKey,
  checkKeymapChord,
  chordFromEvent,
  producesLayoutText,
  customizedActionCount,
  defaultBindings,
  defaultSwallowChords,
  effectiveKeymap,
  eventMatchesChords,
  fixedShortcutLabel,
  fixedTabIndex,
  fixedZoomStep,
  formatChord,
  formatChords,
  matchesFixedFindNext,
  matchesDictationShortcut,
  matchesClosedSearch,
  matchesFixedFindPrevious,
  matchesFixedReloadSwallow,
  matchesFixedStopTurn,
  parseChord,
  removeKeymapChord,
  resetKeymapAction,
  resolveKeymapAction,
  sessionFindStep,
  setKeymapActionChord,
  sanitizeKeymapOverrides,
  shortcutGroups,
  shortcutRowCounts,
  unbindKeymapAction,
  validateChordForBinding,
  type KeyEventLike,
  type KeymapActionId,
  type KeymapOverrides,
} from '../lib/keymap';
import { composerKey } from '../lib/composerKeys';

const ACTION_IDS = KEYMAP_ACTIONS.map((action) => action.id);
const optional = (id: KeymapActionId) =>
  id === 'composerQueueFirst' || id === 'composerInPlace' || id === 'terminalLeader' ||
  id === 'attachReference' || id === 'toggleDock' || id === 'expandReview' ||
  id === 'panelChatOnly' || id === 'panelSplit' || id === 'panelFull' || id === 'panelOverlay';

const CODE_BY_KEY: Readonly<Record<string, string>> = {
  '`': 'Backquote',
  '-': 'Minus',
  '=': 'Equal',
  '[': 'BracketLeft',
  ']': 'BracketRight',
  '\\': 'Backslash',
  ';': 'Semicolon',
  "'": 'Quote',
  ',': 'Comma',
  '.': 'Period',
  '/': 'Slash',
  arrowup: 'ArrowUp',
  arrowdown: 'ArrowDown',
  arrowleft: 'ArrowLeft',
  arrowright: 'ArrowRight',
  escape: 'Escape',
  enter: 'Enter',
  tab: 'Tab',
  space: 'Space',
  backspace: 'Backspace',
  delete: 'Delete',
  home: 'Home',
  end: 'End',
  pageup: 'PageUp',
  pagedown: 'PageDown',
};

const KEY_BY_KEY: Readonly<Record<string, string>> = {
  arrowup: 'ArrowUp',
  arrowdown: 'ArrowDown',
  arrowleft: 'ArrowLeft',
  arrowright: 'ArrowRight',
  escape: 'Escape',
  enter: 'Enter',
  tab: 'Tab',
  space: ' ',
  backspace: 'Backspace',
  delete: 'Delete',
  home: 'Home',
  end: 'End',
  pageup: 'PageUp',
  pagedown: 'PageDown',
};

/** Build a realistic keydown event (with `code`) for a canonical chord. */
function eventFor(chord: string, isMac: boolean): KeyEventLike {
  const parsed = parseChord(chord);
  if (parsed === null) throw new Error(`Cannot build an event for ${chord}`);
  let key: string;
  if (parsed.key.length === 1) {
    key = /[a-z]/.test(parsed.key) && parsed.shift ? parsed.key.toUpperCase() : parsed.key;
  } else {
    key = KEY_BY_KEY[parsed.key] ?? parsed.key;
  }
  let code: string;
  if (/^[a-z]$/.test(parsed.key)) code = `Key${parsed.key.toUpperCase()}`;
  else if (/^[0-9]$/.test(parsed.key)) code = `Digit${parsed.key}`;
  else if (/^f([1-9]|1[0-2])$/.test(parsed.key)) code = parsed.key.toUpperCase();
  else code = CODE_BY_KEY[parsed.key] ?? '';
  return {
    key,
    code,
    ctrlKey: isMac ? parsed.ctrl : parsed.ctrl || parsed.mod,
    metaKey: isMac ? parsed.meta || parsed.mod : parsed.meta,
    altKey: parsed.alt,
    shiftKey: parsed.shift,
  };
}

const MAC_KEYS: Record<KeymapActionId, string[]> = {
  terminalLeader: [],
  composerQueueFirst: [],
  composerInPlace: [],
  composerSend: ['Enter'],
  composerNewline: ['⇧Enter'],
  composerSendMod: ['⌘Enter', '⇧⌘Enter', '⌃Enter', '⌃⇧Enter'],
  composerQueue: ['⌥Enter', '⌥⇧Enter'],
  commandPalette: ['⌘K', '⇧⌘P'],
  searchSessions: ['⇧⌘F'],
  findInSession: ['⌘F'],
  findNext: ['⌘G', '⌃G'],
  findPrevious: ['⇧⌘G', '⌃⇧G'],
  goBack: ['⌘['],
  goForward: ['⌘]'],
  manageMcp: ['⌘;'],
  manageProviders: ['⇧⌘;'],
  addFileSelection: ['⇧⌘L'],
  jumpMessage: ['⇧⌘J', '⌥⌘G'],
  previousMessage: ['⌥⌘['],
  nextMessage: ['⌥⌘]'],
  quickOpen: ['⌘P'],
  toggleFiles: ['⌘\\'],
  toggleDock: [],
  panelChatOnly: [],
  panelSplit: [],
  panelFull: [],
  panelOverlay: [],
  expandReview: [],
  toggleReview: ['⌥⌘B', '⇧⌘R'],
  toggleBrowser: ['⌃⌘B'],
  toggleHome: ['⌘B'],
  openSettings: ['⌘,'],
  openSettingsWindow: ['⇧⌘,'],
  openProject: ['⌘O'],
  selectProject: ['⇧⌘O'],
  selectDraftWorkspace: ['⌥⌘O'],
  cycleDraftWorkspace: ['⌥⌘L'],
  chooseDraftBranch: ['⌥⇧⌘B'],
  searchCommands: ['⇧⌘K'],
  attachFile: ['⌘U'],
  attachReference: [],
  focusComposer: ['⌃L'],
  togglePromptMode: ['⇧⌘X'],
  newSession: ['⌘T', '⌘N'],
  closeTab: ['⌘W'],
  closeSessionTab: ['⌥⌘W'],
  reopenClosedTab: ['⇧⌘T'],
  nextTab: ['⌥⌘→', '⌃Tab', '⇧⌘]'],
  prevTab: ['⌥⌘←', '⌃⇧Tab', '⇧⌘['],
  toggleSidebar: ['⇧⌘B'],
  parentSession: ['⌥⌘↑'],
  workerSessions: ['⌥⌘↓'],
  previousSession: ['⌥↑'],
  nextSession: ['⌥↓'],
  previousUnseen: ['⌥⇧↑'],
  nextUnseen: ['⌥⇧↓'],
  renameSession: ['⌃R'],
  archiveSession: ['⇧⌘S'],
  toggleAutoAccept: ['⇧⌘A'],
  pickModel: ["⌘'"],
  cycleVariant: ['⇧⌘D'],
  cycleAgent: ['⌘.'],
  reverseCycleAgent: ['⇧⌘.'],
  modelPreset1: ['⌥1'],
  modelPreset2: ['⌥2'],
  modelPreset3: ['⌥3'],
  modelPreset4: ['⌥4'],
  modelPreset5: ['⌥5'],
  modelPreset6: ['⌥6'],
  modelPreset7: ['⌥7'],
  modelPreset8: ['⌥8'],
  modelPreset9: ['⌥9'],
  toggleTerminal: ['⌘J', '⌃`'],
  newTerminal: ['⌃⌥T'],
};

const OTHER_KEYS: Record<KeymapActionId, string[]> = {
  terminalLeader: [],
  composerQueueFirst: [],
  composerInPlace: [],
  composerSend: ['Enter'],
  composerNewline: ['Shift+Enter'],
  composerSendMod: ['Ctrl+Enter', 'Ctrl+Shift+Enter'],
  composerQueue: ['Alt+Enter', 'Alt+Shift+Enter'],
  commandPalette: ['Ctrl+K', 'Ctrl+Shift+P'],
  searchSessions: ['Ctrl+Shift+F'],
  findInSession: ['Ctrl+F'],
  findNext: ['Ctrl+G'],
  findPrevious: ['Ctrl+Shift+G'],
  goBack: ['Ctrl+['],
  goForward: ['Ctrl+]'],
  manageMcp: ['Ctrl+;'],
  manageProviders: ['Ctrl+Shift+;'],
  addFileSelection: ['Ctrl+Shift+L'],
  jumpMessage: ['Ctrl+Shift+J', 'Ctrl+Alt+G'],
  previousMessage: ['Ctrl+Alt+['],
  nextMessage: ['Ctrl+Alt+]'],
  quickOpen: ['Ctrl+P'],
  toggleFiles: ['Ctrl+\\'],
  toggleDock: [],
  panelChatOnly: [],
  panelSplit: [],
  panelFull: [],
  panelOverlay: [],
  expandReview: [],
  toggleReview: ['Ctrl+Shift+R'],
  toggleBrowser: ['Ctrl+Alt+B'],
  toggleHome: ['Ctrl+B', 'Alt+Home'],
  openSettings: ['Ctrl+,'],
  openSettingsWindow: ['Ctrl+Shift+,'],
  openProject: ['Ctrl+O'],
  selectProject: ['Ctrl+Shift+O'],
  selectDraftWorkspace: ['Ctrl+Alt+O'],
  cycleDraftWorkspace: ['Ctrl+Alt+L'],
  chooseDraftBranch: ['Ctrl+Alt+Shift+B'],
  searchCommands: ['Ctrl+Shift+K'],
  attachFile: ['Ctrl+U'],
  attachReference: [],
  focusComposer: ['Ctrl+L'],
  togglePromptMode: ['Ctrl+Shift+X'],
  newSession: ['Ctrl+T', 'Ctrl+N'],
  closeTab: ['Ctrl+W'],
  closeSessionTab: ['Ctrl+Alt+W'],
  reopenClosedTab: ['Ctrl+Shift+T'],
  nextTab: ['Ctrl+Alt+→', 'Ctrl+Tab'],
  prevTab: ['Ctrl+Alt+←', 'Ctrl+Shift+Tab'],
  toggleSidebar: ['Ctrl+Shift+B'],
  parentSession: ['Ctrl+Alt+↑'],
  workerSessions: ['Ctrl+Alt+↓'],
  previousSession: ['Alt+↑'],
  nextSession: ['Alt+↓'],
  previousUnseen: ['Alt+Shift+↑'],
  nextUnseen: ['Alt+Shift+↓'],
  renameSession: ['Ctrl+R'],
  archiveSession: ['Ctrl+Shift+S'],
  toggleAutoAccept: ['Ctrl+Shift+A'],
  pickModel: ["Ctrl+'"],
  cycleVariant: ['Ctrl+Shift+D'],
  cycleAgent: ['Ctrl+.'],
  reverseCycleAgent: ['Ctrl+Shift+.'],
  modelPreset1: ['Alt+1'],
  modelPreset2: ['Alt+2'],
  modelPreset3: ['Alt+3'],
  modelPreset4: ['Alt+4'],
  modelPreset5: ['Alt+5'],
  modelPreset6: ['Alt+6'],
  modelPreset7: ['Alt+7'],
  modelPreset8: ['Alt+8'],
  modelPreset9: ['Alt+9'],
  toggleTerminal: ['Ctrl+J', 'Ctrl+`'],
  newTerminal: ['Ctrl+Alt+T'],
};

describe('action registry', () => {
  it.each([true, false])('lets users bind panel layouts without changing the dock toggle (Mac %s)', isMac => {
    const initial = effectiveKeymap({}, isMac);
    expect(initial.bindings.panelChatOnly).toEqual([]);
    expect(initial.bindings.panelSplit).toEqual([]);
    expect(initial.bindings.panelFull).toEqual([]);
    expect(initial.bindings.panelOverlay).toEqual([]);
    const edited = effectiveKeymap({
      panelChatOnly: ['F8'], panelSplit: ['F2', 'F7 F9'], panelFull: ['F3'], panelOverlay: ['F4'],
    }, isMac);
    expect(resolveKeymapAction(eventFor('F4', isMac), edited)).toBe('panelOverlay');
    expect(resolveKeymapAction(eventFor('F3', isMac), edited)).toBe('panelFull');
    expect(resolveKeymapAction(eventFor('F8', isMac), edited)).toBe('panelChatOnly');
    expect(resolveKeymapAction(eventFor('F2', isMac), edited)).toBe('panelSplit');
    expect(edited.bindings.panelSplit).toEqual(['F2', 'F7 F9']);
    expect(edited.bindings.toggleDock).toEqual(initial.bindings.toggleDock);
    expect(edited.bindings.toggleReview).toEqual(initial.bindings.toggleReview);
  });
  it.each([true, false])('keeps Review expansion optional and distinct from opening Review (Mac %s)', isMac => {
    const initial = effectiveKeymap({}, isMac);
    expect(initial.bindings.expandReview).toEqual([]);
    const edited = effectiveKeymap({ expandReview: ['F8', 'F2 F3'] }, isMac);
    expect(edited.bindings.expandReview).toEqual(['F8', 'F2 F3']);
    expect(resolveKeymapAction(eventFor('F8', isMac), edited)).toBe('expandReview');
    expect(edited.bindings.toggleReview).toEqual(initial.bindings.toggleReview);
    const conflict = effectiveKeymap({ expandReview: ['Mod+Shift+R'] }, isMac);
    expect(conflict.bindings.expandReview).toEqual([]);
    expect(conflict.byChord['Mod+Shift+R']).toBe('toggleReview');
    expect(ariaKeyshortcutsForAction('expandReview', { expandReview: [] }, isMac)).toBeUndefined();
  });
  it.each([true, false])('binds the dock independently without taking the Review defaults (Mac %s)', isMac => {
    const initial = effectiveKeymap({}, isMac);
    expect(initial.bindings.toggleDock).toEqual([]);
    const edited = effectiveKeymap({ toggleDock: ['F8', 'F2 F3'] }, isMac);
    expect(edited.bindings.toggleDock).toEqual(['F8', 'F2 F3']);
    expect(resolveKeymapAction(eventFor('F8', isMac), edited)).toBe('toggleDock');
    expect(edited.bindings.toggleReview).toEqual(initial.bindings.toggleReview);
    const conflict = effectiveKeymap({ toggleDock: ['Mod+Shift+R'] }, isMac);
    expect(conflict.bindings.toggleDock).toEqual([]);
    expect(conflict.byChord['Mod+Shift+R']).toBe('toggleReview');
  });

  it('covers the real everyday actions, in groups, with unique ids and canonical defaults', () => {
    expect(new Set(ACTION_IDS).size).toBe(ACTION_IDS.length);
    // T50: four allowed. The macOS composer preserves Control and Command
    // with and without Shift. Mac tab navigation has three alternatives.
    expect(MAX_CHORDS_PER_ACTION).toBe(4);
    // at least the core everyday set from the task card is editable
    for (const id of [
      'commandPalette',
      'pickModel',
      'toggleHome',
      'searchSessions',
      'newSession',
      'openProject',
      'selectProject',
      'selectDraftWorkspace',
      'cycleDraftWorkspace',
      'chooseDraftBranch',
      'searchCommands',
      'attachFile',
      'attachReference',
      'openSettings',
      'openSettingsWindow',
      'findInSession',
      'findNext',
      'findPrevious',
      'goBack',
      'goForward',
      'manageMcp',
      'manageProviders',
      'addFileSelection',
      'jumpMessage',
      'previousMessage',
      'nextMessage',
      'quickOpen',
      'toggleFiles',
      'toggleDock',
      'panelChatOnly',
      'panelSplit',
      'toggleReview',
      'expandReview',
      'toggleTerminal',
      'newTerminal',
      'terminalLeader',
      'toggleSidebar',
      'nextTab',
      'prevTab',
      'closeTab',
      'closeSessionTab',
      'reopenClosedTab',
      'cycleVariant',
      'cycleAgent',
      'reverseCycleAgent',
      'toggleAutoAccept',
      'parentSession',
      'workerSessions',
      'previousSession',
      'nextSession',
      'previousUnseen',
      'nextUnseen',
      'renameSession',
      'archiveSession',
      'focusComposer',
      'togglePromptMode',
    ] as KeymapActionId[]) {
      expect(ACTION_IDS).toContain(id);
    }
    // T54: +2 editable actions (Archive session ⇧⌘S, Focus composer ⌃L).
    // T60: -1 (Toggle Build / Plan removed — no artificial mode switch).
    // T66: +2 editable actions (Previous / Next unread session ⌥⇧↑ / ⌥⇧↓).
    // T65: +2 (Cycle agent ⌘., Reverse cycle agent ⇧⌘.) → 29 editable.
    // T242: jump to message and previous/next user prompts.
    // T271: Add selection to chat from a source file.
    // T278: Back, Forward, MCP servers and Providers.
    // T285: nine independently rebindable model presets.
    // T516 adds two worker navigation shortcuts.
    // The reference chooser can be bound without changing the file shortcut.
    expect(ACTION_IDS).toHaveLength(74);
    expect(KEYMAP_GROUPS.map((group) => group.title)).toEqual([
      'General',
      'Tabs',
      'Sessions',
      'Composer',
      'Models',
      'Terminal',
    ]);
    const groupIds = new Set(KEYMAP_GROUPS.map((group) => group.id));
    for (const action of KEYMAP_ACTIONS) {
      expect(groupIds.has(action.group), action.id).toBe(true);
      expect(action.label.trim().length, action.id).toBeGreaterThan(0);
      expect(action.description.trim().length, action.id).toBeGreaterThan(0);
      for (const isMac of [true, false]) {
        const defaults = action.defaults[isMac ? 'mac' : 'other'];
        if (optional(action.id)) expect(defaults).toEqual([]);
        else expect(defaults.length, `${action.id}/${isMac}`).toBeGreaterThanOrEqual(1);
        if (isMac && action.id === 'composerSendMod') expect(defaults).toEqual([
          'Mod+Enter', 'Mod+Shift+Enter', 'Ctrl+Enter', 'Ctrl+Shift+Enter',
        ]);
        else if (isMac && action.id === 'nextTab') expect(defaults).toEqual([
          'Mod+Alt+ArrowRight', 'Ctrl+Tab', 'Mod+Shift+]',
        ]);
        else if (isMac && action.id === 'prevTab') expect(defaults).toEqual([
          'Mod+Alt+ArrowLeft', 'Ctrl+Shift+Tab', 'Mod+Shift+[',
        ]);
        else expect(defaults.length, `${action.id}/${isMac}`).toBeLessThanOrEqual(2);
        expect(defaults.length, `${action.id}/${isMac}`).toBeLessThanOrEqual(MAX_CHORDS_PER_ACTION);
        for (const raw of defaults) {
          expect(validateChordForBinding(raw, isMac, action.id), `${action.id} ${raw}`).toBeNull();
          expect(canonicalChord(raw, isMac), `${action.id} ${raw}`).not.toBeNull();
        }
      }
    }
  });

  it('has conflict-free platform defaults that resolve to their own action and reserve the fixed Find keys for session search alone', () => {
    for (const isMac of [true, false]) {
      const map = effectiveKeymap({}, isMac);
      const seen = new Map<string, KeymapActionId>();
      for (const action of KEYMAP_ACTIONS) {
        const chords = map.bindings[action.id];
        if (optional(action.id)) expect(chords).toEqual([]);
        else expect(chords.length, action.id).toBeGreaterThanOrEqual(1);
        for (const chord of chords) {
          expect(seen.has(chord), `${chord} duplicated by ${seen.get(chord)} and ${action.id}`).toBe(
            false,
          );
          seen.set(chord, action.id);
          expect(map.byChord[chord]).toBe(action.id);
          // No global action can claim hardcoded keys. Only session Find
          // can step in place of Stop, and only while the search is open.
          const event = eventFor(chord, isMac);
          expect(fixedTabIndex(event, isMac), `${chord} tab`).toBeNull();
          expect(fixedZoomStep(event, isMac), `${chord} zoom`).toBeNull();
          expect(matchesFixedStopTurn(event, isMac), chord).toBe(
            action.id === 'findNext' && chord === (isMac ? 'Ctrl+G' : 'Mod+G'),
          );
          expect(matchesFixedReloadSwallow(event, isMac), `${chord} reload`).toBe(false);
          expect(matchesFixedFindNext(event, isMac), chord).toBe(action.id === 'findNext');
          expect(matchesFixedFindPrevious(event, isMac), chord).toBe(action.id === 'findPrevious');
        }
      }
      expect(seen.get('Mod+G')).toBe('findNext');
      expect(seen.get('Mod+Shift+G')).toBe('findPrevious');
      if (isMac) {
        expect(seen.get('Ctrl+G')).toBe('findNext');
        expect(seen.get('Ctrl+Shift+G')).toBe('findPrevious');
      }
    }
  });
});

describe('chord parsing and formatting', () => {
  it('parses modifiers, aliases, shifted symbols and named keys leniently', () => {
    expect(parseChord('Mod+Shift+P')).toEqual({
      mod: true,
      ctrl: false,
      alt: false,
      shift: true,
      meta: false,
      key: 'p',
    });
    expect(parseChord('mod+shift+p')).toMatchObject({ mod: true, shift: true, key: 'p' });
    expect(parseChord('Cmd+Shift+P')).toMatchObject({ meta: true, shift: true, key: 'p' });
    expect(parseChord('option+cmd+b')).toMatchObject({ alt: true, meta: true, key: 'b' });
    expect(parseChord('Ctrl+Shift+Tab')).toMatchObject({ ctrl: true, shift: true, key: 'tab' });
    expect(parseChord('Alt+ArrowUp')).toMatchObject({ alt: true, key: 'arrowup' });
    expect(parseChord('Alt+↑')).toMatchObject({ alt: true, key: 'arrowup' });
    expect(parseChord('f5')).toMatchObject({ key: 'f5' });
    // Shifted symbols fold into Shift + base key.
    expect(parseChord('Mod+?')).toMatchObject({ mod: true, shift: true, key: '/' });
    expect(parseChord('Mod++')).toMatchObject({ mod: true, shift: true, key: '=' });
    expect(parseChord('Mod+Shift+1')).toMatchObject({ mod: true, shift: true, key: '1' });
    expect(parseChord('  Mod + Shift + P  ')).toMatchObject({ mod: true, shift: true, key: 'p' });
    expect(parseChord('Mod+\\')).toMatchObject({ mod: true, key: '\\' });
    expect(parseChord("Mod+'")).toMatchObject({ mod: true, key: "'" });
    expect(parseChord('Mod+,')).toMatchObject({ mod: true, key: ',' });
  });

  it('rejects malformed, unknown or duplicated-modifier syntax', () => {
    for (const raw of ['', '   ', 'Mod+', 'Mod+Shift', 'Hyper+P', 'Mod+NotAKey', 'F13', 'Mod+Mod+P', 'Ctrl+Ctrl+P']) {
      expect(parseChord(raw), raw).toBeNull();
    }
    // Platform-aware duplicate physical modifier: Mod is Meta on mac, Ctrl elsewhere.
    expect(canonicalChord('Mod+Meta+P', true)).toBeNull();
    expect(canonicalChord('Mod+Ctrl+P', false)).toBeNull();
    expect(canonicalChord('Mod+Ctrl+P', true)).toBe('Mod+Ctrl+P');
    expect(canonicalChord('Mod+Meta+P', false)).toBe('Mod+Meta+P');
  });

  it('canonicalizes platform-aware chords for storage and matching', () => {
    expect(canonicalChord('mod+shift+p', true)).toBe('Mod+Shift+P');
    expect(canonicalChord('Cmd+Shift+P', true)).toBe('Mod+Shift+P');
    expect(canonicalChord('ctrl+r', true)).toBe('Ctrl+R');
    // Non-mac Ctrl is the primary modifier → stored as Mod; formatting keeps Ctrl.
    expect(canonicalChord('ctrl+r', false)).toBe('Mod+R');
    expect(canonicalChord('mod+shift+tab', false)).toBe('Mod+Shift+Tab');
    expect(canonicalChord('alt+mod+b', true)).toBe('Mod+Alt+B');
    expect(canonicalChord('Mod+Alt+B', true)).toBe('Mod+Alt+B');
    expect(canonicalChord('mod+shift+=', false)).toBe('Mod+Shift+=');
    expect(canonicalChord('Mod+Shift+.', true)).toBe('Mod+Shift+.');
    expect(canonicalChord('Mod+?', true)).toBe('Mod+Shift+/');
    expect(canonicalChord('Mod++', true)).toBe('Mod+Shift+=');
    expect(canonicalChord('Mod+Shift++', true)).toBe('Mod+Shift+=');
    expect(canonicalChord('Alt+↑', true)).toBe('Alt+ArrowUp');
    expect(canonicalChord('Shift+1', true)).toBe('Shift+1');
    expect(canonicalChord('Mod+ArrowUp', true)).toBe('Mod+ArrowUp');
    expect(canonicalChord('', true)).toBeNull();
  });

  it('formats compact macOS glyphs and Ctrl/Alt chords elsewhere', () => {
    expect(formatChord('Mod+Shift+P', true)).toBe('⇧⌘P');
    expect(formatChord('Mod+Shift+P', false)).toBe('Ctrl+Shift+P');
    expect(formatChord('Mod+Alt+B', true)).toBe('⌥⌘B');
    expect(formatChord('Mod+Alt+B', false)).toBe('Ctrl+Alt+B');
    // ⌃ on mac, Ctrl elsewhere — the rename chord is Control on every platform.
    expect(formatChord('Ctrl+R', true)).toBe('⌃R');
    expect(formatChord('Ctrl+R', false)).toBe('Ctrl+R');
    expect(formatChord('Mod+R', false)).toBe('Ctrl+R');
    expect(formatChord('Mod+R', true)).toBe('⌘R');
    expect(formatChord('Ctrl+Tab', true)).toBe('⌃Tab');
    expect(formatChord('Ctrl+Shift+Tab', false)).toBe('Ctrl+Shift+Tab');
    expect(formatChord('Alt+ArrowUp', true)).toBe('⌥↑');
    expect(formatChord('Alt+ArrowDown', false)).toBe('Alt+↓');
    expect(formatChord('Mod+\\', true)).toBe('⌘\\');
    expect(formatChord('Mod+\\', false)).toBe('Ctrl+\\');
    expect(formatChord('Mod+,', true)).toBe('⌘,');
    expect(formatChord('Mod+.', true)).toBe('⌘.');
    expect(formatChord('Mod+Shift+.', true)).toBe('⇧⌘.');
    expect(formatChord('Mod+Shift+=', true)).toBe('⇧⌘=');
    expect(formatChord('Mod+Shift+=', false)).toBe('Ctrl+Shift+=');
    expect(formatChord("Mod+'", true)).toBe("⌘'");
    expect(formatChord('Alt+Shift+P', true)).toBe('⌥⇧P');
    expect(formatChord('Alt+Shift+P', false)).toBe('Alt+Shift+P');
    expect(formatChord('F5', true)).toBe('F5');
    expect(formatChord('Escape', true)).toBe('Esc');
    expect(formatChord('Mod+Ctrl+P', true)).toBe('⌃⌘P');
    expect(formatChords(['Mod+K', 'Mod+Shift+P'], true)).toEqual(['⌘K', '⇧⌘P']);
    // Unparseable input is returned untouched so display never throws.
    expect(formatChord('not-a-chord', true)).toBe('not-a-chord');
  });
});

describe('capturing keydown events', () => {
  it('captures platform-aware chords from real keydown events (code preferred)', () => {
    // Cmd+Shift+P on macOS, Ctrl+Shift+P elsewhere.
    expect(
      chordFromEvent({ key: 'P', code: 'KeyP', metaKey: true, shiftKey: true }, true),
    ).toBe('Mod+Shift+P');
    expect(
      chordFromEvent({ key: 'P', code: 'KeyP', ctrlKey: true, shiftKey: true }, false),
    ).toBe('Mod+Shift+P');
    // Option+Shift+P on macOS yields '∏' as event.key; event.code still captures P.
    expect(
      chordFromEvent({ key: '∏', code: 'KeyP', altKey: true, shiftKey: true }, true),
    ).toBe('Alt+Shift+P');
    // On macOS explicit Control is Ctrl; Meta is Mod.
    expect(chordFromEvent({ key: 'r', code: 'KeyR', ctrlKey: true }, true)).toBe('Ctrl+R');
    expect(chordFromEvent({ key: 'r', code: 'KeyR', metaKey: true }, true)).toBe('Mod+R');
    // On other platforms Ctrl is Mod and Meta is explicit Meta.
    expect(chordFromEvent({ key: 'r', code: 'KeyR', ctrlKey: true }, false)).toBe('Mod+R');
    expect(chordFromEvent({ key: 'r', code: 'KeyR', metaKey: true }, false)).toBe('Meta+R');
    expect(
      chordFromEvent({ key: 'ArrowUp', code: 'ArrowUp', altKey: true }, true),
    ).toBe('Alt+ArrowUp');
    expect(chordFromEvent({ key: 'Tab', code: 'Tab', ctrlKey: true }, true)).toBe('Ctrl+Tab');
    expect(chordFromEvent({ key: 'Tab', code: 'Tab', ctrlKey: true }, false)).toBe('Mod+Tab');
    expect(chordFromEvent({ key: '\\', code: 'Backslash', metaKey: true }, true)).toBe('Mod+\\');
    expect(chordFromEvent({ key: ',', code: 'Comma', metaKey: true }, true)).toBe('Mod+,');
  });

  it('handles shifted digits/symbols, modifier-only presses, IME and fallbacks without event.code', () => {
    // Shift+1 is '!' with shiftKey; stored as Shift+1.
    expect(chordFromEvent({ key: '!', code: 'Digit1', shiftKey: true }, true)).toBe('Shift+1');
    expect(chordFromEvent({ key: '?', shiftKey: true }, true)).toBe('Shift+/');
    expect(chordFromEvent({ key: 'P', shiftKey: true }, true)).toBe('Shift+P');
    expect(chordFromEvent({ key: 'P', shiftKey: true }, false)).toBe('Shift+P');
    expect(chordFromEvent({ key: '?', shiftKey: true, ctrlKey: true }, false)).toBe(
      'Mod+Shift+/',
    );
    // Pure modifiers are not chords (keep recording / ignore).
    for (const key of ['Shift', 'Control', 'Alt', 'Meta', 'CapsLock']) {
      expect(chordFromEvent({ key }, true), key).toBeNull();
    }
    // IME composition events never resolve to shortcuts.
    expect(chordFromEvent({ key: 'Process', isComposing: true }, true)).toBeNull();
    expect(chordFromEvent({ key: 'p', code: 'KeyP', metaKey: true, keyCode: 229 }, true)).toBeNull();
    // Unidentifiable keys return null instead of guessing.
    expect(chordFromEvent({ key: 'Dead' }, true)).toBeNull();
    expect(chordFromEvent({ key: 'F13' }, true)).toBeNull();
    expect(chordFromEvent({ key: 'Escape', code: 'Escape' }, true)).toBe('Escape');
  });
});

describe('printable keyboard layout text', () => {
  it('distinguishes Option and Ctrl+Alt characters from their base shortcut keys', () => {
    for (const mac of [true, false]) {
      const mods = { altKey: true, ctrlKey: !mac };
      const text = (key: string, code?: string, extra: Partial<KeyEventLike> = {}) =>
        producesLayoutText({ ...mods, key, code, ...extra }, mac);
      expect(text('@', 'Digit2')).toBe(true);
      expect(text('[', 'Digit5')).toBe(true);
      expect(text('{', 'KeyB')).toBe(true);
      expect(text('|', 'KeyW')).toBe(true);
      expect(text('2', 'Digit2')).toBe(false);
      expect(text('W', 'KeyW', { shiftKey: true })).toBe(false);
      expect(text('[', 'BracketLeft')).toBe(false);
      expect(text('@', 'Digit2', { metaKey: true })).toBe(false);
      expect(text('@', 'Digit2', { ctrlKey: mac })).toBe(false);
      expect(text('@', 'Digit2', { altKey: false })).toBe(false);
      // With no usable code, preserve direct bindings and recognize
      // shifted symbols through the same fallback as shortcut capture.
      expect(text('w')).toBe(false);
      expect(text('@')).toBe(true);
      expect(text('@', 'Unidentified')).toBe(true);
      for (const key of ['Dead', 'Compose', 'Process', 'Unidentified', 'Enter', 'Tab', ' ', '™', '¡']) {
        expect(text(key, 'Digit2'), key).toBe(false);
      }
    }
  });
});

describe('binding validation and reserved fixed keys', () => {
  it('rejects modifier-less printable keys and bare navigation keys, but allows F-keys', () => {
    for (const raw of ['p', 'P', '1', '?', 'Shift+P', 'Shift+1', 'Tab', 'ArrowUp', 'Enter', 'Space']) {
      const message = validateChordForBinding(raw, true);
      expect(message, raw).not.toBeNull();
      expect(message, raw).toMatch(/modifier/);
    }
    expect(validateChordForBinding('p', false)).toMatch(/Ctrl or Alt/);
    expect(validateChordForBinding('p', false)).not.toMatch(/⌘/);
    // F1–F12 work with or without modifiers.
    for (const raw of ['F1', 'F12', 'Shift+F5', 'Alt+F3', 'Mod+Shift+F8']) {
      expect(validateChordForBinding(raw, true), raw).toBeNull();
    }
    for (const raw of ['F13', 'garbage', 'Mod+', 'Mod+Meta+P', 'Mod+Ctrl+P']) {
      expect(validateChordForBinding(raw, raw === 'Mod+Ctrl+P' ? false : true), raw).not.toBeNull();
    }
    // A normal modifier chord is valid.
    expect(validateChordForBinding('Mod+Shift+P', true)).toBeNull();
    expect(validateChordForBinding('Alt+Shift+P', false)).toBeNull();
    expect(validateChordForBinding('Mod+Shift+0', true)).toBeNull();
    expect(validateChordForBinding('Shift+Mod+0', true)).toBeNull();
  });

  it('reserves Esc, system chords, fixed global keys and composer keys', () => {
    const macReserved = [
      'Mod+Q',
      'Mod+H',
      'Mod+M',
      'Mod+Tab',
      'Meta+Tab',
      'Alt+Tab',
      'Mod+R',
      'Mod+Ctrl+R',
      'Mod+G',
      'Mod+Shift+G',
      'Ctrl+G',
      'Ctrl+Shift+G',
      'Mod+=',
      'Mod+Shift+=',
      'Mod+-',
      'Mod+Shift+-',
      'Mod+0',
      'Mod+1',
      'Mod+9',
      'Mod+Enter',
      'Alt+Enter',
    ];
    for (const raw of macReserved) {
      const message = validateChordForBinding(raw, true);
      expect(message, `mac ${raw}`).not.toBeNull();
      expect(message, `mac ${raw}`).toMatch(/reserved/);
    }
    const otherReserved = [
      'Ctrl+Q',
      'Ctrl+H',
      'Ctrl+M',
      'Meta+Tab',
      'Alt+Tab',
      'Alt+F4',
      'Ctrl+G',
      'Mod+G',
      'Mod+Shift+G',
      'Ctrl+=',
      'Ctrl+Shift+=',
      'Ctrl+-',
      'Ctrl+0',
      'Ctrl+1',
      'Ctrl+9',
      'Ctrl+Enter',
      'Alt+Enter',
    ];
    for (const raw of otherReserved) {
      const message = validateChordForBinding(raw, false);
      expect(message, `other ${raw}`).not.toBeNull();
      expect(message, `other ${raw}`).toMatch(/reserved/);
    }
    // Esc is always reserved, with or without extra modifiers.
    for (const raw of ['Escape', 'Shift+Escape', 'Alt+Escape', 'Mod+Escape']) {
      expect(validateChordForBinding(raw, true), raw).toMatch(/Esc is reserved/);
    }
    // Chords that must remain bindable on each platform.
    expect(validateChordForBinding('Mod+Tab', false)).toBeNull(); // nextTab default
    expect(validateChordForBinding('Ctrl+Tab', false)).toBeNull(); // nextTab default
    expect(validateChordForBinding('Mod+R', false)).toBeNull(); // rename default
    expect(validateChordForBinding('Ctrl+R', true)).toBeNull(); // rename default
    expect(validateChordForBinding('Mod+Shift+R', true)).toBeNull(); // review default
    expect(validateChordForBinding('Mod+Alt+B', true)).toBeNull(); // review default
    expect(validateChordForBinding('Ctrl+Shift+G', false)).toMatch(/reserved/); // find previous
    expect(validateChordForBinding('Ctrl+Shift+G', true)).toMatch(/reserved/); // legacy find prev
    expect(validateChordForBinding('Alt+Shift+P', true)).toBeNull();
    // Reserved messages name the fixed action for conflicts.
    expect(validateChordForBinding('Mod+Q', true)).toContain('⌘Q');
    expect(validateChordForBinding('Mod+G', true)).toContain('find next');
    expect(validateChordForBinding('Mod+1', true)).toContain('tab 1–9');
    expect(validateChordForBinding('Mod+=', true)).toContain('zoom');
  });
});

describe('conflict detection and editing helpers', () => {
  it('refuses conflicts with another action and names it', () => {
    // ⌘B is Home's default → palette cannot take it.
    const conflict = checkKeymapChord('Mod+B', 'commandPalette', 0, {}, true);
    expect(conflict).toMatchObject({ kind: 'conflict', actionId: 'toggleHome', chord: 'Mod+B' });
    expect(conflict?.message).toContain('Home');
    expect(conflict?.message).toContain('⌘B');
    // Conflicts check every chord of the other action, including second chords.
    const second = checkKeymapChord('Mod+Shift+O', 'commandPalette', null, {}, true);
    expect(second).toMatchObject({ kind: 'conflict', actionId: 'selectProject' });
    expect(second?.message).toContain('Select project');
    // Non-mac names/actions use Ctrl spellings and the same detection.
    const win = checkKeymapChord('Mod+B', 'commandPalette', 0, {}, false);
    expect(win).toMatchObject({ kind: 'conflict', actionId: 'toggleHome' });
    expect(win?.message).toContain('Ctrl+B');
    // Same action duplicate (adding an existing chord) is refused too.
    const duplicate = checkKeymapChord('Mod+Shift+P', 'commandPalette', null, {}, true);
    expect(duplicate).toMatchObject({ kind: 'conflict', actionId: 'commandPalette' });
    expect(duplicate?.message).toContain('Command palette');
    // Replacing a slot with the exact same chord is allowed (no-op); the
    // palette now has two defaults, so ⇧⌘P is slot 1 and ⌘K is slot 0.
    expect(checkKeymapChord('Mod+Shift+P', 'commandPalette', 1, {}, true)).toBeNull();
    expect(checkKeymapChord('Mod+K', 'commandPalette', 0, {}, true)).toBeNull();
  });

  it('refuses reserved and invalid chords with the right issue kind', () => {
    const reserved = checkKeymapChord('Mod+Q', 'commandPalette', 0, {}, true);
    expect(reserved?.kind).toBe('reserved');
    expect(reserved?.message).toMatch(/reserved/);
    const stop = checkKeymapChord('Ctrl+G', 'commandPalette', 0, {}, true);
    expect(stop?.kind).toBe('reserved');
    expect(stop?.message).toContain('Ctrl+G');
    const invalid = checkKeymapChord('p', 'commandPalette', 0, {}, true);
    expect(invalid?.kind).toBe('invalid');
    expect(invalid?.message).toMatch(/modifier/);
    const esc = checkKeymapChord('Escape', 'commandPalette', 0, {}, true);
    expect(esc?.kind).toBe('reserved');
  });

  it('enforces the four-chord limit and respects freed/unbound chords', () => {
    // newSession ships with two defaults; a third and fourth are allowed.
    expect(checkKeymapChord('Mod+Alt+N', 'newSession', null, {}, true)).toBeNull();
    const three = applyKeymapChord({}, 'newSession', 'Mod+Alt+N', null, true);
    expect(three.ok).toBe(true);
    if (!three.ok) return;
    expect(three.overrides.newSession).toEqual(['Mod+T', 'Mod+N', 'Mod+Alt+N']);
    const four = applyKeymapChord(three.overrides, 'newSession', 'Mod+Alt+M', null, true);
    expect(four.ok).toBe(true);
    if (!four.ok) return;
    expect(four.overrides.newSession).toEqual(['Mod+T', 'Mod+N', 'Mod+Alt+N', 'Mod+Alt+M']);
    // The fifth chord is refused with the limit issue naming the action.
    const full = checkKeymapChord('Mod+Alt+Y', 'newSession', null, four.overrides, true);
    expect(full?.kind).toBe('limit');
    expect(full?.message).toContain('New session');
    expect(full?.message).toContain('4');
    const fifth = applyKeymapChord(four.overrides, 'newSession', 'Mod+Alt+Y', null, true);
    expect(fifth.ok).toBe(false);
    if (!fifth.ok) expect(fifth.issue.kind).toBe('limit');
    // Replacing any existing slot is still allowed at the limit.
    expect(checkKeymapChord('Mod+Alt+Y', 'newSession', 1, four.overrides, true)).toBeNull();
    expect(checkKeymapChord('Mod+Alt+Y', 'newSession', 3, four.overrides, true)).toBeNull();
    // A valid 4-chord override is accepted by the effective keymap.
    const map = effectiveKeymap(four.overrides, true);
    expect(map.bindings.newSession).toEqual([
      'Mod+T',
      'Mod+N',
      'Mod+Alt+N',
      'Mod+Alt+M',
    ]);
    for (const chord of map.bindings.newSession) {
      expect(resolveKeymapAction(eventFor(chord, true), map, true)).toBe('newSession');
    }

    // After unbinding Home, its old ⌘B chord is free for the palette.
    expect(checkKeymapChord('Mod+B', 'commandPalette', 0, { toggleHome: [] }, true)).toBeNull();
    const applied = applyKeymapChord({ toggleHome: [] }, 'commandPalette', 'Mod+B', 0, true);
    expect(applied.ok).toBe(true);
    if (applied.ok) {
      // Replacing slot 0 keeps the palette's second default (⇧⌘P).
      expect(applied.overrides).toEqual({
        toggleHome: [],
        commandPalette: ['Mod+B', 'Mod+Shift+P'],
      });
    }
    // But without unbinding Home the same edit is still refused.
    expect(applyKeymapChord({}, 'commandPalette', 'Mod+B', 0, true).ok).toBe(false);
  });

  it('applies replace/add edits up to four chords, drops no-op overrides and resets per action', () => {
    // Replace the first palette chord (⌘K) with ⌥⌘P; ⇧⌘P stays.
    const replaced = applyKeymapChord({}, 'commandPalette', 'Mod+Alt+P', 0, true);
    expect(replaced).toEqual({
      ok: true,
      overrides: { commandPalette: ['Mod+Alt+P', 'Mod+Shift+P'] },
    });
    // Add a third and fourth chord (up to 4) on top of the two defaults.
    const added = applyKeymapChord({}, 'commandPalette', 'Mod+Alt+P', null, true);
    expect(added).toEqual({
      ok: true,
      overrides: { commandPalette: ['Mod+K', 'Mod+Shift+P', 'Mod+Alt+P'] },
    });
    if (added.ok) {
      const fourth = applyKeymapChord(added.overrides, 'commandPalette', 'Mod+Alt+Y', null, true);
      expect(fourth).toEqual({
        ok: true,
        overrides: {
          commandPalette: ['Mod+K', 'Mod+Shift+P', 'Mod+Alt+P', 'Mod+Alt+Y'],
        },
      });
      if (fourth.ok) {
        const fifth = applyKeymapChord(
          fourth.overrides,
          'commandPalette',
          'Mod+Alt+I',
          null,
          true,
        );
        expect(fifth.ok).toBe(false);
        if (!fifth.ok) expect(fifth.issue.kind).toBe('limit');
        // The rejected fifth write never mutated the four-chord map.
        expect(fourth.overrides.commandPalette).toHaveLength(4);
      }
    }
    // Recording the defaults back removes the override entirely.
    const back = applyKeymapChord(
      { commandPalette: ['Mod+Alt+P', 'Mod+Shift+P'] },
      'commandPalette',
      'Mod+K',
      0,
      true,
    );
    expect(back).toEqual({ ok: true, overrides: {} });
    // Replacing the second chord keeps the first.
    const secondSlot = applyKeymapChord(
      {},
      'newSession',
      'Mod+Alt+N',
      1,
      true,
    );
    expect(secondSlot).toEqual({
      ok: true,
      overrides: { newSession: ['Mod+T', 'Mod+Alt+N'] },
    });
    // A rejected edit returns the issue and does not mutate the input map.
    const before: KeymapOverrides = { toggleHome: [] };
    const rejected = applyKeymapChord(before, 'commandPalette', 'Mod+Q', 0, true);
    expect(rejected.ok).toBe(false);
    expect(before).toEqual({ toggleHome: [] });
  });

  it('Edit (replace-all) replaces every chord of a multi-chord action with one chord', () => {
    // newSession defaults to [⌘T, ⌘N]; Edit with ⌥⇧N drops both defaults.
    const edited = setKeymapActionChord({}, 'newSession', 'Alt+Shift+N', true);
    expect(edited).toEqual({ ok: true, overrides: { newSession: ['Alt+Shift+N'] } });
    if (edited.ok) {
      const map = effectiveKeymap(edited.overrides, true);
      expect(map.bindings.newSession).toEqual(['Alt+Shift+N']);
      expect(resolveKeymapAction(eventFor('Mod+T', true), map, true)).toBeNull();
      expect(resolveKeymapAction(eventFor('Mod+N', true), map, true)).toBeNull();
      expect(resolveKeymapAction(eventFor('Alt+Shift+N', true), map, true)).toBe('newSession');
    }
    // Existing own chords are ignored for conflict detection, so re-recording
    // an existing chord is allowed and collapses the list to it.
    const collapsed = setKeymapActionChord(
      { newSession: ['Mod+T', 'Mod+Alt+N'] },
      'newSession',
      'Mod+Alt+N',
      true,
    );
    expect(collapsed).toEqual({ ok: true, overrides: { newSession: ['Mod+Alt+N'] } });
    // Conflicts with *other* actions are still refused and named.
    const conflict = setKeymapActionChord({}, 'pickModel', 'Mod+B', true);
    expect(conflict.ok).toBe(false);
    if (!conflict.ok) {
      expect(conflict.issue.kind).toBe('conflict');
      expect(conflict.issue.actionId).toBe('toggleHome');
      expect(conflict.issue.message).toContain('Home');
    }
    // Reserved/invalid chords are refused as usual.
    expect(setKeymapActionChord({}, 'pickModel', 'Mod+Q', true).ok).toBe(false);
    expect(setKeymapActionChord({}, 'pickModel', 'p', true).ok).toBe(false);
    // Recording the single default chord back drops the override (Search
    // sessions keeps its one default; the palette now has two).
    expect(
      setKeymapActionChord({ searchSessions: ['Mod+Alt+S'] }, 'searchSessions', 'Mod+Shift+F', true),
    ).toEqual({ ok: true, overrides: {} });
    // For a two-default action, recording just one of its defaults keeps an
    // override with that single chord (it no longer equals the default pair).
    expect(
      setKeymapActionChord({ commandPalette: ['Mod+Alt+P'] }, 'commandPalette', 'Mod+K', true),
    ).toEqual({
      ok: true,
      overrides: { commandPalette: ['Mod+K'] },
    });
    // A moved-away chord can be claimed with replace-all too.
    expect(
      setKeymapActionChord({ toggleHome: [] }, 'commandPalette', 'Mod+B', true),
    ).toEqual({ ok: true, overrides: { toggleHome: [], commandPalette: ['Mod+B'] } });
  });

  it('unbinds, resets and counts customization per platform', () => {
    const unbound = unbindKeymapAction({}, 'commandPalette');
    expect(unbound).toEqual({ commandPalette: [] });
    expect(actionIsCustomized(unbound, 'commandPalette', true)).toBe(true);
    expect(actionIsCustomized(unbound, 'toggleHome', true)).toBe(false);
    expect(customizedActionCount(unbound, true)).toBe(1);

    const reset = resetKeymapAction(unbound, 'commandPalette');
    expect(reset).toEqual({});
    expect(customizedActionCount(reset, true)).toBe(0);
    // Resetting an absent override is a no-op that returns the same object.
    expect(resetKeymapAction(reset, 'commandPalette')).toBe(reset);

    // Effective bindings equal to defaults count as not customized.
    expect(
      actionIsCustomized(
        { commandPalette: ['Mod+K', 'Mod+Shift+P'] },
        'commandPalette',
        true,
      ),
    ).toBe(false);
    expect(
      customizedActionCount({ commandPalette: ['Mod+Alt+P'], toggleHome: [] }, true),
    ).toBe(2);
    // Same overrides on the other platform: Ctrl+R default etc. still match.
    expect(customizedActionCount({ commandPalette: ['Mod+Alt+P'], toggleHome: [] }, false)).toBe(2);
  });
});

describe('effective keymap: overrides, defaults and corruption fallback', () => {
  it('starts from exact platform defaults', () => {
    const mac = effectiveKeymap({}, true);
    const other = effectiveKeymap({}, false);
    // T54 OpenCode truth: ⌘K + ⇧⌘P palette; model picker only ⌘'.
    expect(mac.bindings.commandPalette).toEqual(['Mod+K', 'Mod+Shift+P']);
    expect(other.bindings.commandPalette).toEqual(['Mod+K', 'Mod+Shift+P']);
    expect(mac.bindings.pickModel).toEqual(["Mod+'"]);
    expect(other.bindings.pickModel).toEqual(["Mod+'"]);
    // Browser: ⌃⌘B on macOS, Ctrl+Alt+B elsewhere (OpenCode browser `open`).
    expect(mac.bindings.toggleBrowser).toEqual(['Mod+Ctrl+B']);
    expect(other.bindings.toggleBrowser).toEqual(['Mod+Alt+B']);
    expect(mac.bindings.newSession).toEqual(['Mod+T', 'Mod+N']);
    expect(mac.bindings.toggleReview).toEqual(['Mod+Alt+B', 'Mod+Shift+R']);
    expect(other.bindings.toggleReview).toEqual(['Mod+Shift+R']);
    expect(mac.bindings.renameSession).toEqual(['Ctrl+R']);
    // On non-mac Ctrl is canonicalized to Mod (still displayed as Ctrl+R).
    expect(other.bindings.renameSession).toEqual(['Mod+R']);
    expect(other.bindings.nextTab).toEqual(['Mod+Alt+ArrowRight', 'Mod+Tab']);
    expect(other.bindings.prevTab).toEqual(['Mod+Alt+ArrowLeft', 'Mod+Shift+Tab']);
    expect(mac.bindings.nextTab).toEqual(['Mod+Alt+ArrowRight', 'Ctrl+Tab', 'Mod+Shift+]']);
    expect(mac.bindings.prevTab).toEqual(['Mod+Alt+ArrowLeft', 'Ctrl+Shift+Tab', 'Mod+Shift+[']);
    // Terminal toggle: ⌘J kept, OpenCode Ctrl+` added (canonical Mod+` off mac).
    expect(mac.bindings.toggleTerminal).toEqual(['Mod+J', 'Ctrl+`']);
    expect(other.bindings.toggleTerminal).toEqual(['Mod+J', 'Mod+`']);
    // T54 new editable actions: Archive session ⇧⌘S, Focus composer ⌃L.
    expect(mac.bindings.archiveSession).toEqual(['Mod+Shift+S']);
    expect(mac.bindings.focusComposer).toEqual(['Ctrl+L']);
    expect(other.bindings.archiveSession).toEqual(['Mod+Shift+S']);
    expect(other.bindings.focusComposer).toEqual(['Mod+L']);
    expect(formatChord(other.bindings.renameSession[0], false)).toBe('Ctrl+R');
    // T65: agent cycle follows OpenCode `agent.cycle` / `agent.cycle.reverse`.
    expect(mac.bindings.cycleAgent).toEqual(['Mod+.']);
    expect(mac.bindings.reverseCycleAgent).toEqual(['Mod+Shift+.']);
    expect(other.bindings.cycleAgent).toEqual(['Mod+.']);
    expect(other.bindings.reverseCycleAgent).toEqual(['Mod+Shift+.']);
    expect(formatChord(mac.bindings.cycleAgent[0], true)).toBe('⌘.');
    expect(formatChord(mac.bindings.reverseCycleAgent[0], true)).toBe('⇧⌘.');
  });

  it('genuinely replaces the default: old chord no longer resolves after rebind or unbind', () => {
    const rebind = effectiveKeymap({ commandPalette: ['Mod+Alt+P'] }, true);
    expect(rebind.bindings.commandPalette).toEqual(['Mod+Alt+P']);
    expect(rebind.byChord['Mod+Alt+P']).toBe('commandPalette');
    expect(rebind.byChord['Mod+Shift+P']).toBeUndefined();
    expect(resolveKeymapAction(eventFor('Mod+Shift+P', true), rebind, true)).toBeNull();
    expect(resolveKeymapAction(eventFor('Mod+Alt+P', true), rebind, true)).toBe('commandPalette');

    const unbound = effectiveKeymap({ commandPalette: [] }, true);
    expect(unbound.bindings.commandPalette).toEqual([]);
    expect(resolveKeymapAction(eventFor('Mod+Shift+P', true), unbound, true)).toBeNull();
    expect(resolveKeymapAction(eventFor('Mod+Alt+P', true), unbound, true)).toBeNull();
    // The old default is still one App swallows (so it can never print/find).
    expect(defaultSwallowChords(true).has('Mod+Shift+P')).toBe(true);
  });

  it('applies overrides per platform without changing the other platform defaults', () => {
    const other = effectiveKeymap({ commandPalette: ['Mod+Alt+P'] }, false);
    expect(other.bindings.commandPalette).toEqual(['Mod+Alt+P']);
    expect(formatChord(other.bindings.commandPalette[0], false)).toBe('Ctrl+Alt+P');
    // Non-mac defaults for untouched actions are unchanged.
    expect(other.bindings.toggleReview).toEqual(['Mod+Shift+R']);
    expect(other.bindings.renameSession).toEqual(['Mod+R']);
    // Mac defaults for untouched actions are unchanged too.
    const mac = effectiveKeymap({ commandPalette: ['Mod+Alt+P'] }, true);
    expect(mac.bindings.toggleReview).toEqual(['Mod+Alt+B', 'Mod+Shift+R']);
    expect(mac.bindings.renameSession).toEqual(['Ctrl+R']);
    // Changing ⌘' on mac doesn't affect the non-mac default Ctrl+'.
    const modelMac = effectiveKeymap({ pickModel: ['Mod+Alt+M'] }, true);
    expect(modelMac.bindings.pickModel).toEqual(['Mod+Alt+M']);
    expect(effectiveKeymap({}, false).bindings.pickModel).toEqual(["Mod+'"]);
  });

  it('ignores malformed, reserved, duplicate, over-long and unknown overrides per action', () => {
    const cases: unknown[] = [
      ['garbage'],
      ['p'],
      ['Mod+Q'],
      ['Ctrl+G'],
      ['Mod+Shift+P', 'Mod+Shift+P'],
      ['Mod+Shift+P', 'Mod+Alt+P', 'Mod+Alt+Y', 'Mod+Alt+I', 'Mod+Alt+U'],
      'Mod+Alt+P',
      [42],
      [['Mod+Alt+P']],
    ];
    for (const value of cases) {
      const map = effectiveKeymap(
        { commandPalette: value } as unknown as KeymapOverrides,
        true,
      );
      expect(map.bindings.commandPalette, JSON.stringify(value)).toEqual(['Mod+K', 'Mod+Shift+P']);
    }
    const unknown = effectiveKeymap(
      { notAnAction: ['Mod+Alt+X'] } as unknown as KeymapOverrides,
      true,
    );
    expect(unknown.bindings).toEqual(effectiveKeymap({}, true).bindings);
    // Unbind [] is valid and meaningful.
    expect(effectiveKeymap({ commandPalette: [] }, true).bindings.commandPalette).toEqual([]);
    // A valid override next to a broken one survives.
    const mixed = effectiveKeymap(
      { commandPalette: ['Mod+Alt+P'], quickOpen: ['Mod+Q'] },
      true,
    );
    expect(mixed.bindings.commandPalette).toEqual(['Mod+Alt+P']);
    expect(mixed.bindings.quickOpen).toEqual(['Mod+P']);
  });

  it('drops stored overrides that conflict with another action, unless that action moved/unbound', () => {
    // Palette moved onto Home's default → ignored (defaults win).
    const collision = effectiveKeymap({ commandPalette: ['Mod+B'] }, true);
    expect(collision.bindings.commandPalette).toEqual(['Mod+K', 'Mod+Shift+P']);
    expect(collision.bindings.toggleHome).toEqual(['Mod+B']);
    expect(collision.byChord['Mod+B']).toBe('toggleHome');

    // Home unbound first → palette may take its old chord.
    const freed = effectiveKeymap({ toggleHome: [], commandPalette: ['Mod+B'] }, true);
    expect(freed.bindings.toggleHome).toEqual([]);
    expect(freed.bindings.commandPalette).toEqual(['Mod+B']);
    expect(freed.byChord['Mod+B']).toBe('commandPalette');

    // Two actions claiming the same chord: one falls back to defaults, the
    // effective keymap stays conflict-free (each chord maps to one action).
    const two = effectiveKeymap(
      { commandPalette: ['Mod+Alt+P'], searchSessions: ['Mod+Alt+P'] },
      true,
    );
    const owners = Object.entries(two.byChord).filter(([chord]) => chord === 'Mod+Alt+P');
    expect(owners).toHaveLength(1);
    const effectiveChords = Object.values(two.bindings).flat();
    expect(new Set(effectiveChords).size).toBe(effectiveChords.length);

    // A rebind that only conflicts with another action's *override* is allowed
    // when that other action moved away from the chord.
    const moved = effectiveKeymap(
      { commandPalette: ['Mod+Alt+P'], toggleHome: ['Mod+Shift+P'] },
      true,
    );
    expect(moved.bindings.commandPalette).toEqual(['Mod+Alt+P']);
    expect(moved.bindings.toggleHome).toEqual(['Mod+Shift+P']);
    expect(resolveKeymapAction(eventFor('Mod+Shift+P', true), moved, true)).toBe('toggleHome');
    expect(resolveKeymapAction(eventFor('Mod+B', true), moved, true)).toBeNull();
  });

  it('resolves events to actions (including non-mod and multi-chord bindings) and ignores IME', () => {
    const mac = effectiveKeymap({}, true);
    expect(resolveKeymapAction(eventFor('Mod+Shift+P', true), mac, true)).toBe('commandPalette');
    expect(resolveKeymapAction(eventFor('Mod+Alt+B', true), mac, true)).toBe('toggleReview');
    expect(resolveKeymapAction(eventFor('Mod+Shift+R', true), mac, true)).toBe('toggleReview');
    expect(resolveKeymapAction(eventFor('Alt+ArrowUp', true), mac, true)).toBe('previousSession');
    // T66: OpenCode `session.previous.unseen` / `session.next.unseen` defaults.
    expect(resolveKeymapAction(eventFor('Alt+Shift+ArrowUp', true), mac, true)).toBe(
      'previousUnseen',
    );
    expect(resolveKeymapAction(eventFor('Alt+Shift+ArrowDown', true), mac, true)).toBe(
      'nextUnseen',
    );
    expect(resolveKeymapAction(eventFor('Ctrl+R', true), mac, true)).toBe('renameSession');
    expect(resolveKeymapAction(eventFor('Mod+N', true), mac, true)).toBe('newSession');
    expect(resolveKeymapAction(eventFor("Mod+'", true), mac, true)).toBe('pickModel');
    expect(resolveKeymapAction(eventFor('Ctrl+Tab', true), mac, true)).toBe('nextTab');
    const other = effectiveKeymap({}, false);
    expect(resolveKeymapAction(eventFor('Mod+Shift+P', false), other, false)).toBe('commandPalette');
    expect(resolveKeymapAction(eventFor('Alt+Shift+ArrowUp', false), other, false)).toBe(
      'previousUnseen',
    );
    expect(resolveKeymapAction(eventFor('Alt+Shift+ArrowDown', false), other, false)).toBe(
      'nextUnseen',
    );
    expect(resolveKeymapAction(eventFor('Ctrl+R', false), other, false)).toBe('renameSession');
    expect(resolveKeymapAction(eventFor('Ctrl+Shift+R', false), other, false)).toBe(
      'toggleReview',
    );
    // Non-matching and modifier-only events resolve to nothing.
    expect(resolveKeymapAction(eventFor('Mod+Alt+Z', true), mac, true)).toBeNull();
    expect(resolveKeymapAction({ key: 'Shift', shiftKey: true }, mac, true)).toBeNull();
    const composing = { ...eventFor('Mod+Shift+P', true), isComposing: true };
    expect(resolveKeymapAction(composing, mac, true)).toBeNull();

    // A recorded F-key or Alt chord works without Mod.
    const fkey = effectiveKeymap({ commandPalette: ['F5'] }, true);
    expect(resolveKeymapAction(eventFor('F5', true), fkey, true)).toBe('commandPalette');
    expect(resolveKeymapAction(eventFor('Mod+Shift+P', true), fkey, true)).toBeNull();
    const altChord = effectiveKeymap({ commandPalette: ['Alt+Shift+P'] }, true);
    expect(resolveKeymapAction(eventFor('Alt+Shift+P', true), altChord, true)).toBe('commandPalette');
  });

  it('recognizes multi-chord additions and removes old resolution after replacing a slot', () => {
    const added = effectiveKeymap({ commandPalette: ['Mod+Shift+P', 'Mod+Alt+P'] }, true);
    expect(resolveKeymapAction(eventFor('Mod+Shift+P', true), added, true)).toBe('commandPalette');
    expect(resolveKeymapAction(eventFor('Mod+Alt+P', true), added, true)).toBe('commandPalette');
    const replaced = effectiveKeymap({ commandPalette: ['Mod+Alt+P'] }, true);
    expect(resolveKeymapAction(eventFor('Mod+Shift+P', true), replaced, true)).toBeNull();
    expect(resolveKeymapAction(eventFor('Mod+Alt+P', true), replaced, true)).toBe('commandPalette');
  });
});

describe('T50 — four-chord bindings, per-chord removal and aria-keyshortcuts', () => {
  it('builds a four-chord action through Add and keeps every chord dispatchable', () => {
    let overrides: KeymapOverrides = {};
    // Two default chords (⌘K, ⇧⌘P) + two Add recordings = the four-chord ceiling.
    const added = ['Mod+Alt+P', 'Mod+Alt+Y'];
    for (const chord of added) {
      const result = applyKeymapChord(overrides, 'commandPalette', chord, null, true);
      expect(result.ok).toBe(true);
      if (!result.ok) return;
      overrides = result.overrides;
    }
    expect(overrides.commandPalette).toEqual(['Mod+K', 'Mod+Shift+P', ...added]);
    const map = effectiveKeymap(overrides, true);
    expect(map.bindings.commandPalette).toEqual(['Mod+K', 'Mod+Shift+P', ...added]);
    for (const chord of ['Mod+K', 'Mod+Shift+P', ...added]) {
      expect(resolveKeymapAction(eventFor(chord, true), map, true)).toBe('commandPalette');
    }
    // A fifth chord is refused with the limit issue; the four-chord list is
    // untouched and survives a JSON/sanitize round-trip.
    const fifth = applyKeymapChord(overrides, 'commandPalette', 'Mod+Alt+U', null, true);
    expect(fifth.ok).toBe(false);
    if (!fifth.ok) expect(fifth.issue.kind).toBe('limit');
    expect(sanitizeKeymapOverrides(JSON.parse(JSON.stringify(overrides)), true)).toEqual(overrides);
    // Five persisted chords for one action are rejected wholesale -> defaults.
    const five = {
      commandPalette: ['Mod+Alt+P', 'Mod+Alt+Y', 'Mod+Alt+I', 'Mod+Alt+U', 'Mod+Alt+Z'],
    } as unknown as KeymapOverrides;
    expect(sanitizeKeymapOverrides(five, true)).toEqual({});
    expect(effectiveKeymap(five, true).bindings.commandPalette).toEqual(['Mod+K', 'Mod+Shift+P']);
    expect(
      sanitizeKeymapOverrides({ newSession: ['Mod+T', 'Mod+N', 'Mod+Alt+N', 'Mod+Alt+M'] }, true),
    ).toEqual({ newSession: ['Mod+T', 'Mod+N', 'Mod+Alt+N', 'Mod+Alt+M'] });
    // Settings rows show all four keycaps in order.
    const rows = shortcutGroups(true, overrides).flatMap((group) => group.rows);
    const row = rows.find((entry) => entry.kind === 'action' && entry.action.id === 'commandPalette');
    expect(row?.kind === 'action' ? row.keys : null).toEqual(['⌘K', '⇧⌘P', '⌥⌘P', '⌥⌘Y']);
  });

  it('removes one chord, leaves the others in order and lets the removed chord go dead', () => {
    const four: KeymapOverrides = {
      newSession: ['Mod+T', 'Mod+Alt+N', 'Mod+Alt+M', 'Mod+Alt+K'],
    };
    const removed = removeKeymapChord(four, 'newSession', 2, true);
    expect(removed).toEqual({
      ok: true,
      overrides: { newSession: ['Mod+T', 'Mod+Alt+N', 'Mod+Alt+K'] },
    });
    if (!removed.ok) return;
    const map = effectiveKeymap(removed.overrides, true);
    expect(map.bindings.newSession).toEqual(['Mod+T', 'Mod+Alt+N', 'Mod+Alt+K']);
    expect(resolveKeymapAction(eventFor('Mod+Alt+M', true), map, true)).toBeNull();
    expect(resolveKeymapAction(eventFor('Mod+Alt+N', true), map, true)).toBe('newSession');
    expect(resolveKeymapAction(eventFor('Mod+Alt+K', true), map, true)).toBe('newSession');
    // Removing the first, then the last remaining chord ends explicitly unbound.
    const first = removeKeymapChord(
      { commandPalette: ['Mod+Alt+P', 'Mod+Alt+Y'] },
      'commandPalette',
      0,
      true,
    );
    expect(first).toEqual({ ok: true, overrides: { commandPalette: ['Mod+Alt+Y'] } });
    if (!first.ok) return;
    const last = removeKeymapChord(first.overrides, 'commandPalette', 0, true);
    expect(last).toEqual({ ok: true, overrides: { commandPalette: [] } });
    if (!last.ok) return;
    expect(effectiveKeymap(last.overrides, true).bindings.commandPalette).toEqual([]);
    // Removing from an already unbound action is refused and mutates nothing.
    const before: KeymapOverrides = { commandPalette: [] };
    const rejected = removeKeymapChord(before, 'commandPalette', 0, true);
    expect(rejected.ok).toBe(false);
    if (!rejected.ok) expect(rejected.issue.kind).toBe('invalid');
    expect(before).toEqual({ commandPalette: [] });
    // Out-of-range and non-integer slots are rejected too (the palette has two defaults).
    expect(removeKeymapChord({}, 'commandPalette', 2, true).ok).toBe(false);
    expect(removeKeymapChord({}, 'commandPalette', -1, true).ok).toBe(false);
    expect(removeKeymapChord({}, 'commandPalette', 0.5, true).ok).toBe(false);
    expect(removeKeymapChord({ newSession: [] }, 'newSession', 0, true).ok).toBe(false);
  });

  it('removes individual chords from default pairs and restores via Reset', () => {
    // newSession defaults to [⌘T, ⌘N]: removing the second leaves ⌘T only.
    const one = removeKeymapChord({}, 'newSession', 1, true);
    expect(one).toEqual({ ok: true, overrides: { newSession: ['Mod+T'] } });
    if (!one.ok) return;
    const map = effectiveKeymap(one.overrides, true);
    expect(resolveKeymapAction(eventFor('Mod+T', true), map, true)).toBe('newSession');
    expect(resolveKeymapAction(eventFor('Mod+N', true), map, true)).toBeNull();
    expect(actionIsCustomized(one.overrides, 'newSession', true)).toBe(true);
    // Removing the remaining chord unbinds completely (same as Unbind).
    const none = removeKeymapChord(one.overrides, 'newSession', 0, true);
    expect(none).toEqual({ ok: true, overrides: { newSession: [] } });
    // Reset restores both default chords.
    expect(resetKeymapAction({ newSession: [] }, 'newSession')).toEqual({});
    // toggleReview has two macOS defaults; removing the first leaves ⇧⌘R.
    expect(removeKeymapChord({}, 'toggleReview', 0, true)).toEqual({
      ok: true,
      overrides: { toggleReview: ['Mod+Shift+R'] },
    });
    // On non-mac it has one default chord -> removing it unbinds.
    expect(removeKeymapChord({}, 'toggleReview', 0, false)).toEqual({
      ok: true,
      overrides: { toggleReview: [] },
    });
    // A 4-chord override that starts with the default pair drops back to Reset
    // once only the default chords remain.
    expect(
      removeKeymapChord(
        { newSession: ['Mod+T', 'Mod+N', 'Mod+Alt+N', 'Mod+Alt+M'] },
        'newSession',
        3,
        true,
      ),
    ).toEqual({ ok: true, overrides: { newSession: ['Mod+T', 'Mod+N', 'Mod+Alt+N'] } });
    expect(
      removeKeymapChord(
        { newSession: ['Mod+T', 'Mod+N', 'Mod+Alt+N'] },
        'newSession',
        2,
        true,
      ),
    ).toEqual({ ok: true, overrides: {} });
    // A custom single chord on a single-default action: removing it unbinds
    // rather than silently restoring the default (Reset is the explicit way).
    expect(removeKeymapChord({ commandPalette: ['Mod+Alt+P'] }, 'commandPalette', 0, true)).toEqual({
      ok: true,
      overrides: { commandPalette: [] },
    });
  });

  it('keeps conflict, duplicate and reserved validation across three/four-chord lists', () => {
    const four: KeymapOverrides = {
      commandPalette: ['Mod+Shift+P', 'Mod+Alt+P', 'Mod+Alt+Y', 'Mod+Alt+I'],
    };
    // A 4th-slot conflict with another action is refused and named.
    const conflict = checkKeymapChord('Mod+B', 'commandPalette', 3, four, true);
    expect(conflict).toMatchObject({ kind: 'conflict', actionId: 'toggleHome' });
    // Replacing with a chord already in the same action is a duplicate conflict.
    expect(checkKeymapChord('Mod+Alt+Y', 'commandPalette', 3, four, true)).toMatchObject({
      kind: 'conflict',
      actionId: 'commandPalette',
    });
    // Any slot can be replaced with a free chord while at the four-chord limit.
    expect(applyKeymapChord(four, 'commandPalette', 'Mod+Alt+U', 3, true)).toEqual({
      ok: true,
      overrides: { commandPalette: ['Mod+Shift+P', 'Mod+Alt+P', 'Mod+Alt+Y', 'Mod+Alt+U'] },
    });
    // Reserved/invalid chords stay refused in any slot.
    expect(checkKeymapChord('Mod+Q', 'commandPalette', 2, four, true)?.kind).toBe('reserved');
    expect(checkKeymapChord('p', 'commandPalette', null, four, true)?.kind).toBe('invalid');
    // A persisted 4-chord override that conflicts falls back per action while
    // the other action keeps its chords.
    const drop = effectiveKeymap(
      { commandPalette: ['Mod+Shift+P', 'Mod+Alt+P', 'Mod+Alt+Y', 'Mod+B'] },
      true,
    );
    expect(drop.bindings.commandPalette).toEqual(['Mod+K', 'Mod+Shift+P']);
    expect(drop.bindings.toggleHome).toEqual(['Mod+B']);
    // A 4-chord action may claim a chord freed by another action's unbind.
    const freed = effectiveKeymap(
      { toggleHome: [], commandPalette: ['Mod+Shift+P', 'Mod+Alt+P', 'Mod+Alt+Y', 'Mod+B'] },
      true,
    );
    expect(freed.bindings.commandPalette).toEqual([
      'Mod+Shift+P',
      'Mod+Alt+P',
      'Mod+Alt+Y',
      'Mod+B',
    ]);
    // Edit (replace-all) still collapses a 4-chord action to a single chord.
    expect(setKeymapActionChord(four, 'commandPalette', 'Mod+Alt+Z', true)).toEqual({
      ok: true,
      overrides: { commandPalette: ['Mod+Alt+Z'] },
    });
  });

  it('maps canonical chords to ARIA keyshortcuts tokens per platform', () => {
    expect(ariaKeyshortcutsForChord('Mod+Shift+P', true)).toBe('Meta+Shift+P');
    expect(ariaKeyshortcutsForChord('Mod+Shift+P', false)).toBe('Control+Shift+P');
    expect(ariaKeyshortcutsForChord('Ctrl+R', true)).toBe('Control+R');
    expect(ariaKeyshortcutsForChord('Ctrl+R', false)).toBe('Control+R');
    expect(ariaKeyshortcutsForChord('Mod+Alt+B', true)).toBe('Meta+Alt+B');
    expect(ariaKeyshortcutsForChord('Alt+ArrowUp', true)).toBe('Alt+ArrowUp');
    expect(ariaKeyshortcutsForChord('Mod+Tab', true)).toBe('Meta+Tab');
    expect(ariaKeyshortcutsForChord('Ctrl+Shift+Tab', false)).toBe('Control+Shift+Tab');
    expect(ariaKeyshortcutsForChord('Mod+,', true)).toBe('Meta+,');
    expect(ariaKeyshortcutsForChord('Mod+\\', true)).toBe('Meta+\\');
    expect(ariaKeyshortcutsForChord('Mod+.', true)).toBe('Meta+.');
    expect(ariaKeyshortcutsForChord('Mod+=', true)).toBe('Meta+=');
    expect(ariaKeyshortcutsForChord('F5', true)).toBe('F5');
    expect(ariaKeyshortcutsForChord('Mod+Space', true)).toBe('Meta+Space');
    expect(ariaKeyshortcutsForChord('Alt+Shift+ArrowDown', false)).toBe('Alt+Shift+ArrowDown');
    expect(ariaKeyshortcutsForChord('not-a-chord', true)).toBeNull();
    expect(ariaKeyshortcutsForChord('Mod+Meta+P', true)).toBeNull();
  });

  it('lists every effective chord for aria-keyshortcuts and omits unbound actions', () => {
    expect(ariaKeyshortcuts(['Mod+T', 'Mod+N'], true)).toBe('Meta+T Meta+N');
    expect(ariaKeyshortcuts(['Mod+T', 'Mod+N'], false)).toBe('Control+T Control+N');
    expect(ariaKeyshortcuts([], true)).toBeUndefined();
    expect(ariaKeyshortcuts(['Mod+Shift+P', 'Mod+Shift+P'], true)).toBe('Meta+Shift+P');
    const four = ['Mod+Shift+P', 'Mod+Alt+P', 'Mod+Alt+Y', 'Mod+Alt+I'];
    expect(ariaKeyshortcuts(four, true)).toBe('Meta+Shift+P Meta+Alt+P Meta+Alt+Y Meta+Alt+I');
    expect(ariaKeyshortcuts(four, false)).toBe(
      'Control+Shift+P Control+Alt+P Control+Alt+Y Control+Alt+I',
    );
    expect(ariaKeyshortcutsForAction('newSession', {}, true)).toBe('Meta+T Meta+N');
    expect(ariaKeyshortcutsForAction('toggleReview', {}, true)).toBe('Meta+Alt+B Meta+Shift+R');
    expect(ariaKeyshortcutsForAction('toggleReview', {}, false)).toBe('Control+Shift+R');
    expect(ariaKeyshortcutsForAction('pickModel', {}, true)).toBe("Meta+'");
    expect(ariaKeyshortcutsForAction('commandPalette', {}, true)).toBe('Meta+K Meta+Shift+P');
    expect(ariaKeyshortcutsForAction('toggleBrowser', {}, true)).toBe('Meta+Control+B');
    expect(ariaKeyshortcutsForAction('toggleBrowser', {}, false)).toBe('Control+Alt+B');
    expect(ariaKeyshortcutsForAction('archiveSession', {}, true)).toBe('Meta+Shift+S');
    expect(ariaKeyshortcutsForAction('focusComposer', {}, true)).toBe('Control+L');
    expect(ariaKeyshortcutsForAction('commandPalette', { commandPalette: four }, true)).toBe(
      'Meta+Shift+P Meta+Alt+P Meta+Alt+Y Meta+Alt+I',
    );
    // Unbound => undefined (attribute omitted), never a stale default.
    expect(ariaKeyshortcutsForAction('toggleHome', { toggleHome: [] }, true)).toBeUndefined();
    // Invalid or conflicting persisted overrides fall back to the defaults.
    expect(ariaKeyshortcutsForAction('commandPalette', { commandPalette: ['Mod+B'] }, true)).toBe(
      'Meta+K Meta+Shift+P',
    );
    expect(ariaKeyshortcutsForAction('commandPalette', { commandPalette: ['Mod+Q'] }, true)).toBe(
      'Meta+K Meta+Shift+P',
    );
    expect(ariaKeyshortcutsForAction('commandPalette', { commandPalette: [] }, true)).toBeUndefined();
  });
});

describe('fixed shortcut helpers (hardcoded in App, never editable)', () => {
  it('maps Mod+1…Mod+9 to 0-based tab indexes and nothing else', () => {
    for (const isMac of [true, false]) {
      for (let digit = 1; digit <= 9; digit += 1) {
        expect(fixedTabIndex(eventFor(`Mod+${digit}`, isMac), isMac)).toBe(digit - 1);
      }
      expect(fixedTabIndex(eventFor('Mod+0', isMac), isMac)).toBeNull();
      expect(fixedTabIndex(eventFor('Mod+Shift+1', isMac), isMac)).toBeNull();
      expect(fixedTabIndex(eventFor('Mod+Alt+1', isMac), isMac)).toBeNull();
      expect(fixedTabIndex(eventFor('Alt+1', isMac), isMac)).toBeNull();
    }
    // On macOS explicit Ctrl+1 is not the fixed tab chord.
    expect(fixedTabIndex(eventFor('Ctrl+1', true), true)).toBeNull();
  });

  it('maps zoom chords (incl. shifted +/_ and keypad-style symbols) to in/out/reset', () => {
    for (const isMac of [true, false]) {
      expect(fixedZoomStep(eventFor('Mod+=', isMac), isMac)).toBe(1);
      expect(fixedZoomStep(eventFor('Mod+Shift+=', isMac), isMac)).toBe(1);
      expect(fixedZoomStep(eventFor('Mod+-', isMac), isMac)).toBe(-1);
      expect(fixedZoomStep(eventFor('Mod+Shift+-', isMac), isMac)).toBe(-1);
      expect(fixedZoomStep(eventFor('Mod+0', isMac), isMac)).toBe(0);
      expect(fixedZoomStep(eventFor('Mod+Alt+=', isMac), isMac)).toBeNull();
      expect(fixedZoomStep(eventFor('Mod+Shift+0', isMac), isMac)).toBeNull();
      expect(fixedZoomStep(eventFor('Alt+=', isMac), isMac)).toBeNull();
    }
    // On macOS explicit Ctrl+= is not the fixed zoom chord (Mod is ⌘).
    expect(fixedZoomStep(eventFor('Ctrl+=', true), true)).toBeNull();
  });

  it('only opens closed-tab search for Control+H outside macOS', () => {
    expect(matchesClosedSearch(eventFor('Ctrl+H', false), false)).toBe(true);
    expect(matchesClosedSearch(eventFor('Ctrl+Shift+H', false), false)).toBe(false);
    expect(matchesClosedSearch(eventFor('Ctrl+H', true), true)).toBe(false);
    expect(matchesClosedSearch(eventFor('Mod+H', true), true)).toBe(false);
  });

  it('matches the fixed find next/previous chords, including the legacy macOS Ctrl+G', () => {
    expect(matchesFixedFindNext(eventFor('Mod+G', true), true)).toBe(true);
    expect(matchesFixedFindNext(eventFor('Ctrl+G', true), true)).toBe(true);
    expect(matchesFixedFindNext(eventFor('Mod+Shift+G', true), true)).toBe(false);
    expect(matchesFixedFindNext(eventFor('Alt+Mod+G', true), true)).toBe(false);
    expect(matchesFixedFindNext(eventFor('Ctrl+G', false), false)).toBe(true);
    expect(matchesFixedFindNext(eventFor('Mod+G', false), false)).toBe(true);
    expect(matchesFixedFindNext(eventFor('Mod+Shift+G', false), false)).toBe(false);
    expect(matchesFixedFindPrevious(eventFor('Mod+Shift+G', true), true)).toBe(true);
    expect(matchesFixedFindPrevious(eventFor('Ctrl+Shift+G', true), true)).toBe(true);
    expect(matchesFixedFindPrevious(eventFor('Mod+G', true), true)).toBe(false);
    expect(matchesFixedFindPrevious(eventFor('Ctrl+Shift+G', false), false)).toBe(true);
    expect(matchesFixedFindPrevious(eventFor('Mod+Shift+G', false), false)).toBe(true);
  });

  it('matches stop-turn (Ctrl+G on mac, Ctrl+G/Mod+G elsewhere) and the macOS reload swallow', () => {
    expect(matchesFixedStopTurn(eventFor('Ctrl+G', true), true)).toBe(true);
    expect(matchesFixedStopTurn(eventFor('Mod+G', true), true)).toBe(false);
    expect(matchesFixedStopTurn(eventFor('Ctrl+Shift+G', true), true)).toBe(false);
    expect(matchesFixedStopTurn(eventFor('Ctrl+G', false), false)).toBe(true);
    expect(matchesFixedStopTurn(eventFor('Mod+G', false), false)).toBe(true);
    expect(matchesFixedStopTurn(eventFor('Meta+G', false), false)).toBe(false);

    expect(matchesFixedReloadSwallow(eventFor('Mod+R', true), true)).toBe(true);
    expect(matchesFixedReloadSwallow(eventFor('Mod+Ctrl+R', true), true)).toBe(true);
    expect(matchesFixedReloadSwallow(eventFor('Ctrl+R', true), true)).toBe(false);
    expect(matchesFixedReloadSwallow(eventFor('Mod+Shift+R', true), true)).toBe(false);
    expect(matchesFixedReloadSwallow(eventFor('Ctrl+R', false), false)).toBe(false);
    expect(matchesFixedReloadSwallow(eventFor('Mod+R', false), false)).toBe(false);
  });

  it('keeps navigation, composer and draft shortcuts out of swallowed defaults', () => {
    for (const isMac of [true, false]) {
      const swallow = defaultSwallowChords(isMac);
      for (const action of KEYMAP_ACTIONS) {
        if (
          action.group === 'composer' ||
          action.id === 'findNext' || action.id === 'findPrevious' ||
          action.id.startsWith('modelPreset') ||
          action.id === 'selectDraftWorkspace' ||
          action.id === 'cycleDraftWorkspace' ||
          action.id === 'chooseDraftBranch' ||
          action.id === 'addFileSelection' ||
          action.id === 'jumpMessage' ||
          action.id === 'previousMessage' ||
          action.id === 'nextMessage' ||
          action.id === 'workerSessions' ||
          action.id === 'parentSession' ||
          action.id === 'previousSession' ||
          action.id === 'nextSession' ||
          action.id === 'previousUnseen' ||
          action.id === 'nextUnseen'
        ) {
          for (const chord of defaultBindings(action.id, isMac)) {
            expect(swallow.has(chord), `${action.id} ${chord}`).toBe(false);
          }
        } else {
          for (const chord of defaultBindings(action.id, isMac)) {
            expect(swallow.has(chord), `${action.id} ${chord}`).toBe(true);
          }
        }
      }
      // The set is canonical per platform (non-mac Ctrl chords are Mod token).
      expect(swallow.has('Mod+W')).toBe(true);
    }
    expect(defaultSwallowChords(true).has('Ctrl+R')).toBe(true); // rename default
    expect(defaultSwallowChords(false).has('Mod+R')).toBe(true);
  });

  it('matches arbitrary chord lists for the terminal toggle', () => {
    const chords = ['Mod+Alt+J', 'F9'];
    expect(eventMatchesChords(eventFor('Mod+Alt+J', true), chords, true)).toBe(true);
    expect(eventMatchesChords(eventFor('F9', true), chords, true)).toBe(true);
    expect(eventMatchesChords(eventFor('Mod+J', true), chords, true)).toBe(false);
    expect(eventMatchesChords(eventFor('Ctrl+Alt+J', false), chords, false)).toBe(true);
    expect(eventMatchesChords({ key: 'Shift', shiftKey: true }, chords, true)).toBe(false);
    expect(fixedShortcutLabel('findNext', true)).toBe('⌘G');
    expect(fixedShortcutLabel('findPrevious', true)).toBe('⇧⌘G');
    expect(fixedShortcutLabel('findNext', false)).toBe('Ctrl+G');
    expect(fixedShortcutLabel('findPrevious', false)).toBe('Ctrl+Shift+G');
  });
});

describe('sanitizeKeymapOverrides', () => {
  it('keeps only valid, canonical, conflict-free, meaningful overrides', () => {
    const raw: unknown = {
      commandPalette: ['mod+alt+p'],
      toggleHome: [],
      toggleFiles: 'Mod+Alt+G',
      quickOpen: ['Mod+Q'], // reserved
      // T50: five chords is over the four-chord limit (four would be valid).
      searchSessions: ['Mod+Alt+S', 'Mod+Alt+Shift+S', 'Mod+Alt+Y', 'Mod+Alt+I', 'Mod+Alt+U'],
      findInSession: ['p'], // modifier-less
      closeTab: ['Mod+O'], // conflicts with Open project's default
      reopenClosedTab: ['Mod+Alt+S', 'Mod+Alt+S'], // duplicate within action
      notAnAction: ['Mod+Alt+X'],
    };
    expect(sanitizeKeymapOverrides(raw, true)).toEqual({
      commandPalette: ['Mod+Alt+P'],
      toggleHome: [],
    });
    expect(sanitizeKeymapOverrides(null, true)).toEqual({});
    expect(sanitizeKeymapOverrides('nope', true)).toEqual({});
    expect(sanitizeKeymapOverrides([], true)).toEqual({});
    expect(sanitizeKeymapOverrides({}, true)).toEqual({});
    // No-op overrides (identical to defaults) are dropped. The palette default
    // is now the two-chord pair; a legacy stored ⇧⌘P-only override is NOT a
    // no-op any more and is kept as a real customization.
    expect(
      sanitizeKeymapOverrides({ commandPalette: ['Mod+K', 'Mod+Shift+P'] }, true),
    ).toEqual({});
    expect(sanitizeKeymapOverrides({ searchSessions: ['Mod+Shift+F'] }, true)).toEqual({});
    expect(sanitizeKeymapOverrides({ commandPalette: ['Mod+Shift+P'] }, true)).toEqual({
      commandPalette: ['Mod+Shift+P'],
    });
    // Unbind survives, and a chord freed by an unbind can be taken by another action.
    expect(
      sanitizeKeymapOverrides({ toggleHome: [], commandPalette: ['Mod+B'] }, true),
    ).toEqual({ toggleHome: [], commandPalette: ['Mod+B'] });
    expect(
      sanitizeKeymapOverrides({ toggleHome: [], closeTab: ['Mod+B'] }, true),
    ).toEqual({ toggleHome: [], closeTab: ['Mod+B'] });
    // A moved-away chord can be taken by another action.
    expect(
      sanitizeKeymapOverrides(
        { toggleHome: ['Mod+Shift+P'], commandPalette: ['Mod+B'] },
        true,
      ),
    ).toEqual({ toggleHome: ['Mod+Shift+P'], commandPalette: ['Mod+B'] });
    // Platform-aware: Ctrl+R is a no-op on non-mac (rename default) but Ctrl+Q is reserved.
    expect(sanitizeKeymapOverrides({ renameSession: ['Ctrl+R'] }, false)).toEqual({});
    expect(sanitizeKeymapOverrides({ commandPalette: ['Ctrl+Q'] }, false)).toEqual({});
    expect(sanitizeKeymapOverrides({ commandPalette: ['Ctrl+Alt+P'] }, false)).toEqual({
      commandPalette: ['Mod+Alt+P'],
    });
  });
});

describe('Settings → Shortcuts model', () => {
  it('groups editable actions and fixed rows in display order with exact default keycaps', () => {
    const mac = shortcutGroups(true);
    expect(mac.map((group) => group.title)).toEqual([
      'General',
      'Tabs',
      'Sessions',
      'Composer',
      'Models',
      'Terminal',
    ]);
    expect(shortcutRowCounts(mac)).toEqual({ editable: 74, fixed: 12 });
    for (const group of mac) {
      for (const row of group.rows) {
        if (row.kind === 'action') {
          expect(row.keys, row.action.id).toEqual(MAC_KEYS[row.action.id]);
          expect(row.changed, row.action.id).toBe(false);
          if (optional(row.action.id)) expect(row.bindings).toEqual([]);
          else expect(row.bindings.length, row.action.id).toBeGreaterThan(0);
        } else {
          expect(row.keys.length, row.id).toBeGreaterThan(0);
          expect(row.description.trim().length, row.id).toBeGreaterThan(0);
        }
      }
    }
    const other = shortcutGroups(false);
    expect(shortcutRowCounts(other)).toEqual({ editable: 74, fixed: 15 });
    expect(other.flatMap((group) => group.rows).find((row) =>
      row.kind === 'fixed' && row.id === 'searchClosedTabs')?.keys).toEqual(['Ctrl+H']);
    for (const group of other) {
      for (const row of group.rows) {
        if (row.kind === 'action') expect(row.keys, row.action.id).toEqual(OTHER_KEYS[row.action.id]);
      }
    }
    // Every editable action appears exactly once; every action is editable.
    const editableIds = mac
      .flatMap((group) => group.rows)
      .flatMap((row) => (row.kind === 'action' ? [row.action.id] : []));
    expect(editableIds).toEqual(ACTION_IDS);
    expect(new Set(editableIds).size).toBe(ACTION_IDS.length);
    const composer = mac.find((group) => group.id === 'composer');
    expect(composer?.rows.map((row) => row.kind === 'fixed' ? 'fixed:' + row.id : row.action.id)).toEqual([
      'composerSend', 'composerNewline', 'composerSendMod', 'composerQueue',
      'composerQueueFirst', 'composerInPlace',
      'fixed:composerSlash', 'fixed:composerMention', 'fixed:composerEscape', 'fixed:composerDictation',
    ]);
    expect(composer?.note).toMatch(/fixed/i);
  });

  it('limits dictation to deliberate presses and yields to bound chords and their sequences', () => {
    for (const mac of [true, false]) {
      const base = {
        key: 'M', code: 'KeyM', shiftKey: true, ctrlKey: !mac, metaKey: mac, isTrusted: true, defaultPrevented: false,
        getModifierState: () => false,
      };
      const match = (extra: object) => matchesDictationShortcut({ ...base, ...extra }, mac);
      expect(match({})).toBe(true);
      for (const invalid of [
        { shiftKey: false }, { altKey: true }, { key: 'Dead' }, { code: 'KeyN' },
        { ctrlKey: true, metaKey: true }, { defaultPrevented: true }, { isComposing: true },
        { keyCode: 229 }, { getModifierState: () => true }, { isTrusted: false },
      ]) expect(match(invalid)).toBe(false);
      for (const binding of ['Mod+Shift+M', 'F7 Mod+Shift+M', 'Mod+Shift+M F7']) {
        const overrides = { commandPalette: [binding] };
        expect(effectiveKeymap(overrides, mac).byChord[binding]).toBe('commandPalette');
        expect(shortcutGroups(mac, overrides).flatMap(group => group.rows)
          .some(row => row.kind === 'fixed' && row.id === 'composerDictation')).toBe(false);
      }
    }
  });

  it('leaves the Windows caption keys to explicit shortcuts or sequences and never claims macOS', () => {
    const defaults = effectiveKeymap({}, false);
    const fixed = (mac: boolean, overrides: KeymapOverrides = {}) =>
      shortcutGroups(mac, overrides).flatMap(group => group.rows)
        .flatMap(row => row.kind === 'fixed' && row.id.startsWith('window') ? [row.id] : []);
    expect(fixed(true)).toEqual([]);
    expect(fixed(false)).toEqual(['windowNew', 'windowFullscreen', 'windowClose']);
    for (const [chord, id] of [
      ['Mod+Shift+N', 'windowNew'], ['F11', 'windowFullscreen'], ['Mod+Shift+W', 'windowClose'],
    ]) {
      const event = eventFor(chord, false);
      expect(captionKey(event, defaults)).toBe(id);
      expect(captionKey(event, effectiveKeymap({}, true))).toBeNull();
      expect(captionKey({ ...event, keyCode: 229 }, defaults)).toBeNull();
      expect(captionKey({ ...event, isComposing: true }, defaults)).toBeNull();
      expect(captionKey({ ...event, altKey: true }, defaults)).toBeNull();
      expect(captionKey({ ...event, key: 'Dead' }, defaults)).toBeNull();
      const overrides = { commandPalette: [chord] };
      expect(effectiveKeymap(overrides, false).byChord[chord]).toBe('commandPalette');
      expect(captionKey(event, effectiveKeymap(overrides, false))).toBeNull();
      expect(fixed(false, overrides)).not.toContain(id);
    }
    // The sequence editor currently reserves W. Even a supplied effective
    // map containing this continuation must not trigger a window close.
    expect(effectiveKeymap({ commandPalette: ['F7 Mod+Shift+W'] }, false).byChord['F7 Mod+Shift+W']).toBeUndefined();
    const leader = effectiveKeymap({}, false);
    leader.byChord['F7 Mod+Shift+W'] = 'commandPalette';
    expect(leader.byChord['F7 Mod+Shift+W']).toBe('commandPalette');
    expect(captionKey(eventFor('Mod+Shift+W', false), leader)).toBeNull();
    for (const key of ['Mod+W', 'Mod+Alt+W', 'Shift+F11', 'F10']) {
      expect(captionKey(eventFor(key, false), defaults)).toBeNull();
    }
  });

  it('documents fixed rows with their real keycaps per platform', () => {
    const fixed = (isMac: boolean) => {
      const map = new Map<string, { keys: string[]; description: string; label: string }>();
      for (const group of shortcutGroups(isMac)) {
        for (const row of group.rows) {
          if (row.kind === 'fixed') map.set(row.id, row);
        }
      }
      return map;
    };
    const mac = fixed(true);
    expect(mac.get('findNextPrev')?.keys).toEqual(['⌘G', '⇧⌘G']);
    expect(mac.get('zoom')?.keys).toEqual(['⌘=', '⌘-', '⌘0']);
    expect(mac.get('stopTurn')?.keys).toEqual(['Esc', 'Ctrl+G']);
    expect(mac.get('stopTurn')?.description).toMatch(/stops a running turn/i);
    expect(mac.get('tabDigits')?.keys).toEqual(['⌘1…⌘9']);
    expect(mac.get('composerSlash')?.keys).toEqual(['/']);
    expect(mac.get('composerMention')?.keys).toEqual(['@']);
    expect(mac.get('composerEscape')?.keys).toEqual(['Esc']);
    expect(mac.has('composerSend')).toBe(false);
    expect(mac.has('composerQueue')).toBe(false);
    expect(mac.get('modelSlash')?.keys).toEqual(['/model']);
    expect(mac.get('terminalCopy')?.keys).toEqual(['⌘C']);
    expect(mac.get('terminalCopy')?.description).toContain('Ctrl+Shift+C also copies');
    expect(mac.get('terminalCopy')?.description).toContain('Ctrl+C interrupts');
    expect(mac.get('terminalPaste')?.keys).toEqual(['⌘V']);
    expect(mac.get('terminalKillLine')?.keys).toEqual(['⌘⌫']);
    const other = fixed(false);
    expect(other.get('findNextPrev')?.keys).toEqual(['Ctrl+G', 'Ctrl+Shift+G']);
    expect(other.get('zoom')?.keys).toEqual(['Ctrl+=', 'Ctrl+-', 'Ctrl+0']);
    expect(other.get('stopTurn')?.keys).toEqual(['Esc', 'Ctrl+G']);
    expect(other.get('tabDigits')?.keys).toEqual(['Ctrl+1…9']);
    expect(other.has('composerSendMod')).toBe(false);
    expect(other.has('composerNewline')).toBe(false);
    expect(other.get('terminalCopy')?.keys).toEqual(['Ctrl+Shift+C']);
    expect(other.get('terminalPaste')?.keys).toEqual(['Ctrl+Shift+V']);
    expect(other.has('terminalKillLine')).toBe(false);
    expect(mac.get('composerDictation')?.keys).toEqual(['⇧⌘M']);
    expect(other.get('composerDictation')?.keys).toEqual(['Ctrl+Shift+M']);
    const all = shortcutGroups(false).flatMap((group) => group.rows);
    for (const row of all) {
      if (row.kind === 'fixed') {
        expect(row.keys.join(' '), row.id).not.toMatch(/[⌘⇧⌥⌃]/);
      }
    }
    // T54: Archive session and the OpenCode terminal chord are now real, and
    // the stale ⇧⌘E browser default is gone from the shortcut model.
    const text = JSON.stringify(shortcutGroups(true));
    expect(text).toContain('Archive session');
    expect(text).toContain('⇧⌘S');
    expect(text).toContain('⌃⌘B');
    expect(text).toContain('⌃`');
    // Shift+Cmd+Enter and Shift+Cmd+E share a prefix, but are distinct keys.
    const keycaps = shortcutGroups(true).flatMap((group) => group.rows.flatMap((row) => row.keys));
    expect(keycaps).not.toContain('⇧⌘E');
    expect(keycaps).toContain('⇧⌘Enter');
    expect(text).not.toContain('"Mod+Shift+E"');
    // Mod+U now targets the workspace file attachment picker only.
    const attach = shortcutGroups(true).flatMap((group) => group.rows)
      .find((row) => row.kind === 'action' && row.action.id === 'attachFile');
    expect(attach?.keys).toEqual(['⌘U']);
    expect(text).not.toContain('Attach image');
  });

  it('renders overrides, unbinds and customization flags in the editor rows', () => {
    const overrides: KeymapOverrides = {
      commandPalette: ['Mod+Alt+P'],
      toggleHome: [],
      toggleReview: ['Mod+Shift+R'],
      newSession: ['Mod+Alt+N'],
    };
    const mac = shortcutGroups(true, overrides);
    const rows = new Map(
      mac.flatMap((group) => group.rows).flatMap((row) =>
        row.kind === 'action' ? [[row.action.id, row] as const] : [],
      ),
    );
    expect(rows.get('commandPalette')?.keys).toEqual(['⌥⌘P']);
    expect(rows.get('commandPalette')?.changed).toBe(true);
    expect(rows.get('toggleHome')?.keys).toEqual([]);
    expect(rows.get('toggleHome')?.changed).toBe(true);
    expect(rows.get('toggleHome')?.bindings).toEqual([]);
    expect(rows.get('toggleReview')?.keys).toEqual(['⇧⌘R']);
    expect(rows.get('toggleReview')?.changed).toBe(true);
    expect(rows.get('newSession')?.keys).toEqual(['⌥⌘N']);
    expect(rows.get('newSession')?.changed).toBe(true);
    // Untouched actions stay flagged as default.
    expect(rows.get('quickOpen')?.keys).toEqual(['⌘P']);
    expect(rows.get('quickOpen')?.changed).toBe(false);

    const other = shortcutGroups(false, overrides);
    const otherRows = new Map(
      other.flatMap((group) => group.rows).flatMap((row) =>
        row.kind === 'action' ? [[row.action.id, row] as const] : [],
      ),
    );
    expect(otherRows.get('commandPalette')?.keys).toEqual(['Ctrl+Alt+P']);
    expect(otherRows.get('newSession')?.keys).toEqual(['Ctrl+Alt+N']);
    // Invalid/reserved overrides are never displayed as bindings.
    const bad = shortcutGroups(true, {
      commandPalette: ['Mod+Q'],
      toggleHome: ['Mod+Shift+P'],
    });
    const badRows = new Map(
      bad.flatMap((group) => group.rows).flatMap((row) =>
        row.kind === 'action' ? [[row.action.id, row] as const] : [],
      ),
    );
    expect(badRows.get('commandPalette')?.keys).toEqual(['⌘K', '⇧⌘P']);
    expect(badRows.get('toggleHome')?.keys).toEqual(['⌘B']);
    expect(badRows.get('commandPalette')?.changed).toBe(false);
    expect(badRows.get('toggleHome')?.changed).toBe(false);
  });
});

describe('T54 — OpenCode keymap truth (palette ⌘K, model ⌘\', browser ⌃⌘B, new actions)', () => {
  it('resolves every platform default from a real keydown event to its own action', () => {
    for (const isMac of [true, false]) {
      const map = effectiveKeymap({}, isMac);
      for (const action of KEYMAP_ACTIONS) {
        for (const chord of defaultBindings(action.id, isMac)) {
          const event = eventFor(chord, isMac);
          if (action.id === 'findNext' || action.id === 'findPrevious') {
            expect(sessionFindStep(event, map), chord).toBe(action.id === 'findNext' ? 1 : -1);
            expect(resolveKeymapAction(event, map), chord).toBeNull();
            continue;
          }
          expect(sessionFindStep(event, map), chord).toBeNull();
          if (action.group === 'composer') {
            expect(composerKey(event, map), chord).toBe(action.id);
            expect(resolveKeymapAction(event, map), chord).toBeNull();
            continue;
          }
          expect(
            resolveKeymapAction(eventFor(chord, isMac), map, isMac),
            `${isMac ? 'mac' : 'other'} ${action.id} ${chord}`,
          ).toBe(action.id);
        }
      }
      // No chord is shared by two defaults (the byChord map cannot hide one).
      expect(Object.keys(map.byChord)).toHaveLength(
        Object.values(map.bindings).reduce((total, chords) => total + chords.length, 0),
      );
    }
  });

  it('gives ⌘K and ⇧⌘P to the palette and only ⌘\' to the model picker', () => {
    for (const isMac of [true, false]) {
      const map = effectiveKeymap({}, isMac);
      expect(defaultBindings('commandPalette', isMac)).toEqual(['Mod+K', 'Mod+Shift+P']);
      expect(defaultBindings('pickModel', isMac)).toEqual(["Mod+'"]);
      expect(resolveKeymapAction(eventFor('Mod+K', isMac), map, isMac)).toBe('commandPalette');
      expect(resolveKeymapAction(eventFor('Mod+Shift+P', isMac), map, isMac)).toBe(
        'commandPalette',
      );
      expect(resolveKeymapAction(eventFor("Mod+'", isMac), map, isMac)).toBe('pickModel');
      // The old inverted binding is dead for the model picker.
      expect(map.byChord['Mod+K']).not.toBe('pickModel');
      expect(map.bindings.pickModel).not.toContain('Mod+K');
    }
    // The old wrong default is refused when re-recorded onto the model picker.
    for (const isMac of [true, false]) {
      const issue = checkKeymapChord('Mod+K', 'pickModel', 0, {}, isMac);
      expect(issue).toMatchObject({ kind: 'conflict', actionId: 'commandPalette' });
      expect(issue?.message).toContain('Command palette');
    }
    // A persisted legacy override that put ⌘K on the model picker is ignored
    // (it conflicts with the palette default), so the picker falls back to ⌘'.
    for (const isMac of [true, false]) {
      expect(sanitizeKeymapOverrides({ pickModel: ['Mod+K'] }, isMac)).toEqual({});
      const legacy = effectiveKeymap({ pickModel: ['Mod+K'] }, isMac);
      expect(legacy.bindings.pickModel).toEqual(["Mod+'"]);
      expect(resolveKeymapAction(eventFor('Mod+K', isMac), legacy, isMac)).toBe('commandPalette');
    }
  });

  it('uses OpenCode\'s browser chord ⌃⌘B on macOS and Ctrl+Alt+B elsewhere; ⇧⌘E is dead', () => {
    const mac = effectiveKeymap({}, true);
    const other = effectiveKeymap({}, false);
    expect(defaultBindings('toggleBrowser', true)).toEqual(['Mod+Ctrl+B']);
    expect(defaultBindings('toggleBrowser', false)).toEqual(['Mod+Alt+B']);
    // Real keydown with BOTH Control and Meta on macOS (⌃⌘B) captures.
    const macBrowser = chordFromEvent(
      { key: 'b', code: 'KeyB', ctrlKey: true, metaKey: true },
      true,
    );
    expect(macBrowser).toBe('Mod+Ctrl+B');
    expect(resolveKeymapAction({ key: 'b', code: 'KeyB', ctrlKey: true, metaKey: true }, mac, true)).toBe(
      'toggleBrowser',
    );
    // Non-mac browser chord is Ctrl+Alt+B.
    expect(resolveKeymapAction({ key: 'b', code: 'KeyB', ctrlKey: true, altKey: true }, other, false)).toBe(
      'toggleBrowser',
    );
    // The old ⇧⌘E / Ctrl+Shift+E default no longer resolves to anything.
    expect(
      resolveKeymapAction({ key: 'E', code: 'KeyE', metaKey: true, shiftKey: true }, mac, true),
    ).toBeNull();
    expect(
      resolveKeymapAction({ key: 'E', code: 'KeyE', ctrlKey: true, shiftKey: true }, other, false),
    ).toBeNull();
    expect(defaultSwallowChords(true).has('Mod+Shift+E')).toBe(false);
    // ⌘B / Ctrl+B still belong to Home; the browser chord is a different chord.
    expect(resolveKeymapAction(eventFor('Mod+B', true), mac, true)).toBe('toggleHome');
    expect(resolveKeymapAction(eventFor('Mod+B', false), other, false)).toBe('toggleHome');
  });

  it('offers extra navigation chords only on their platforms and preserves the primary gestures', () => {
    for (const mac of [true, false]) {
      const map = effectiveKeymap({}, mac);
      const action = (key: string) => resolveKeymapAction(eventFor(key, mac), map);
      expect(action('Mod+Shift+[')).toBe(mac ? 'prevTab' : null);
      expect(action('Mod+Shift+]')).toBe(mac ? 'nextTab' : null);
      expect(action('Alt+Home')).toBe(mac ? null : 'toggleHome');
      expect(action('Mod+B')).toBe('toggleHome');
      expect(action('Mod+Shift+J')).toBe('jumpMessage');
      expect(action('Mod+Alt+G')).toBe('jumpMessage');
      expect(action('Mod+Alt+[')).toBe('previousMessage');
      expect(action('Mod+Alt+]')).toBe('nextMessage');
    }
  });

  it('keeps saved owners of newly offered keys without fabricating an override or losing the originals', () => {
    for (const mac of [true, false]) {
      const keys: KeymapOverrides = {
        toggleDock: ['Mod+Alt+G'],
        ...(mac ? { toggleReview: ['Mod+Shift+['], toggleFiles: ['Mod+Shift+]'] } : { toggleFiles: ['Alt+Home'] }),
      };
      expect(sanitizeKeymapOverrides(keys, mac)).toEqual(keys);
      const map = effectiveKeymap(keys, mac);
      expect(map.bindings.jumpMessage).toEqual(['Mod+Shift+J']);
      expect(map.bindings.toggleHome).toEqual(['Mod+B']);
      expect(map.bindings.prevTab).toEqual(['Mod+Alt+ArrowLeft', mac ? 'Ctrl+Shift+Tab' : 'Mod+Shift+Tab']);
      expect(map.bindings.nextTab).toEqual(['Mod+Alt+ArrowRight', mac ? 'Ctrl+Tab' : 'Mod+Tab']);
      for (const [owner, [chord]] of Object.entries(keys)) {
        expect(resolveKeymapAction(eventFor(chord, mac), map)).toBe(owner);
      }
      // A rejected assignment cannot suppress an otherwise free default.
      const corrupt = { toggleDock: ['Mod+Alt+G', 'Mod+B'] };
      expect(sanitizeKeymapOverrides(corrupt, mac)).toEqual({});
      expect(effectiveKeymap(corrupt, mac).byChord['Mod+Alt+G']).toBe('jumpMessage');
    }
  });

  it('honors an explicit unbind, rebind or removal of just one alternative across reloads', () => {
    for (const mac of [true, false]) {
      const overrides = { jumpMessage: [], toggleHome: ['F7'], prevTab: ['F8'], nextTab: [] };
      expect(sanitizeKeymapOverrides(overrides, mac)).toEqual(overrides);
      const map = effectiveKeymap(overrides, mac);
      for (const key of ['Mod+Shift+[', 'Mod+Shift+]', 'Alt+Home', 'Mod+B', 'Mod+Shift+J', 'Mod+Alt+G']) {
        expect(resolveKeymapAction(eventFor(key, mac), map)).toBeNull();
      }
      expect(map.byChord.F7).toBe('toggleHome');
      expect(map.byChord.F8).toBe('prevTab');
      const primary = { jumpMessage: ['Mod+Shift+J'] };
      expect(sanitizeKeymapOverrides(primary, mac)).toEqual(primary);
      expect(effectiveKeymap(primary, mac).byChord['Mod+Alt+G']).toBeUndefined();
      expect(effectiveKeymap(resetKeymapAction(primary, 'jumpMessage'), mac).byChord['Mod+Alt+G']).toBe('jumpMessage');
    }
  });

  it('adds OpenCode tab, terminal, archive and focus-composer chords without losing old defaults', () => {
    for (const isMac of [true, false]) {
      const map = effectiveKeymap({}, isMac);
      // Tabs: OpenCode's alt+cmd arrows plus the existing Ctrl+Tab pair.
      expect(defaultBindings('nextTab', isMac)).toEqual([
        'Mod+Alt+ArrowRight',
        isMac ? 'Ctrl+Tab' : 'Mod+Tab',
        ...(isMac ? ['Mod+Shift+]'] : []),
      ]);
      expect(defaultBindings('prevTab', isMac)).toEqual([
        'Mod+Alt+ArrowLeft',
        isMac ? 'Ctrl+Shift+Tab' : 'Mod+Shift+Tab',
        ...(isMac ? ['Mod+Shift+['] : []),
      ]);
      expect(resolveKeymapAction(eventFor('Mod+Alt+ArrowRight', isMac), map, isMac)).toBe('nextTab');
      expect(resolveKeymapAction(eventFor('Mod+Alt+ArrowLeft', isMac), map, isMac)).toBe('prevTab');
      expect(resolveKeymapAction(eventFor('Ctrl+Tab', isMac), map, isMac)).toBe('nextTab');
      expect(resolveKeymapAction(eventFor('Ctrl+Shift+Tab', isMac), map, isMac)).toBe('prevTab');
      // Terminal: Ctrl+` (OpenCode terminal.toggle) stays alongside ⌘J / Ctrl+J.
      expect(defaultBindings('toggleTerminal', isMac)).toEqual([
        'Mod+J',
        isMac ? 'Ctrl+`' : 'Mod+`',
      ]);
      expect(resolveKeymapAction(eventFor('Ctrl+`', isMac), map, isMac)).toBe('toggleTerminal');
      expect(resolveKeymapAction(eventFor('Mod+J', isMac), map, isMac)).toBe('toggleTerminal');
      // Archive session ⇧⌘S and Focus composer ⌃L are editable, real defaults.
      expect(defaultBindings('archiveSession', isMac)).toEqual(['Mod+Shift+S']);
      expect(resolveKeymapAction(eventFor('Mod+Shift+S', isMac), map, isMac)).toBe('archiveSession');
      expect(defaultBindings('focusComposer', isMac)).toEqual([isMac ? 'Ctrl+L' : 'Mod+L']);
      expect(resolveKeymapAction(eventFor('Ctrl+L', isMac), map, isMac)).toBe('focusComposer');
      // T65: agent cycle / reverse cycle (OpenCode agent.cycle / agent.cycle.reverse).
      expect(defaultBindings('cycleAgent', isMac)).toEqual(['Mod+.']);
      expect(defaultBindings('reverseCycleAgent', isMac)).toEqual(['Mod+Shift+.']);
      expect(resolveKeymapAction(eventFor('Mod+.', isMac), map, isMac)).toBe('cycleAgent');
      expect(
        resolveKeymapAction(eventFor('Mod+Shift+.', isMac), map, isMac),
      ).toBe('reverseCycleAgent');
    }
    // Ctrl+L on macOS is Control+L (not ⌘L); ⌘L is not a default.
    expect(resolveKeymapAction(eventFor('Mod+L', true), effectiveKeymap({}, true), true)).toBeNull();
    // The new actions can be rebound/unbound like every other editable action.
    const rebound = effectiveKeymap(
      { archiveSession: ['Mod+Alt+S'], focusComposer: [] },
      true,
    );
    expect(rebound.bindings.archiveSession).toEqual(['Mod+Alt+S']);
    expect(resolveKeymapAction(eventFor('Mod+Alt+S', true), rebound, true)).toBe('archiveSession');
    expect(resolveKeymapAction(eventFor('Mod+Shift+S', true), rebound, true)).toBeNull();
    expect(resolveKeymapAction(eventFor('Ctrl+L', true), rebound, true)).toBeNull();
  });
});

describe('T66 unseen-navigation keymap actions', () => {
  it('rebinds, validates and falls back the previous/next unread actions', () => {
    const mac = effectiveKeymap({}, true);
    // Defaults are OpenCode's shift+alt+up / shift+alt+down, one chord each.
    expect(mac.bindings.previousUnseen).toEqual(['Alt+Shift+ArrowUp']);
    expect(mac.bindings.nextUnseen).toEqual(['Alt+Shift+ArrowDown']);
    expect(mac.bindings.previousUnseen).toHaveLength(1);
    expect(mac.bindings.nextUnseen).toHaveLength(1);

    // Valid custom chords replace the defaults for both actions.
    const custom = effectiveKeymap(
      { previousUnseen: ['Alt+Shift+P'], nextUnseen: ['Alt+Shift+N'] },
      true,
    );
    expect(custom.bindings.previousUnseen).toEqual(['Alt+Shift+P']);
    expect(custom.bindings.nextUnseen).toEqual(['Alt+Shift+N']);
    expect(resolveKeymapAction(eventFor('Alt+Shift+P', true), custom, true)).toBe('previousUnseen');
    expect(resolveKeymapAction(eventFor('Alt+Shift+ArrowUp', true), custom, true)).toBeNull();
    expect(resolveKeymapAction(eventFor('Alt+Shift+N', true), custom, true)).toBe('nextUnseen');

    // Unbinding removes resolution (and does not swallow the native arrow chord).
    const unbound = effectiveKeymap({ previousUnseen: [], nextUnseen: [] }, true);
    expect(resolveKeymapAction(eventFor('Alt+Shift+ArrowUp', true), unbound, true)).toBeNull();
    expect(resolveKeymapAction(eventFor('Alt+Shift+ArrowDown', true), unbound, true)).toBeNull();
    expect(defaultSwallowChords(true).has('Alt+Shift+ArrowUp')).toBe(false);
    expect(defaultSwallowChords(true).has('Alt+Shift+ArrowDown')).toBe(false);

    // An override colliding with another action's default falls back to the default.
    const conflict = effectiveKeymap({ previousUnseen: ['Alt+ArrowDown'] }, true);
    expect(conflict.bindings.previousUnseen).toEqual(['Alt+Shift+ArrowUp']);
    expect(conflict.bindings.nextSession).toEqual(['Alt+ArrowDown']);

    // Malformed / reserved / over-cap overrides fall back per action.
    const malformed = effectiveKeymap(
      {
        previousUnseen: ['NotAKey'],
        nextUnseen: ['Mod+Q'],
      },
      true,
    );
    expect(malformed.bindings.previousUnseen).toEqual(['Alt+Shift+ArrowUp']);
    expect(malformed.bindings.nextUnseen).toEqual(['Alt+Shift+ArrowDown']);
    const tooMany = effectiveKeymap(
      {
        nextUnseen: ['Alt+Shift+1', 'Alt+Shift+2', 'Alt+Shift+3', 'Alt+Shift+4', 'Alt+Shift+5'],
      },
      true,
    );
    expect(tooMany.bindings.nextUnseen).toEqual(['Alt+Shift+ArrowDown']);
    expect(MAX_CHORDS_PER_ACTION).toBe(4);

    // sanitizeKeymapOverrides keeps a valid unseen override and rejects bad data.
    expect(
      sanitizeKeymapOverrides({ previousUnseen: ['Alt+Shift+U'], nextUnseen: [] }, true),
    ).toEqual({ previousUnseen: ['Alt+Shift+U'], nextUnseen: [] });
    expect(sanitizeKeymapOverrides({ previousUnseen: ['Alt+Shift+U'] }, false)).toEqual({
      previousUnseen: ['Alt+Shift+U'],
    });
  });
});


describe('Quick switcher shortcuts', () => {
  it('keeps the project, command and file scopes independently rebindable', () => {
    for (const mac of [true, false]) {
      const map = effectiveKeymap({}, mac);
      for (const [key, action] of Object.entries({
        'Mod+O': 'openProject', 'Mod+Shift+O': 'selectProject', 'Mod+P': 'quickOpen',
        'Mod+K': 'commandPalette', 'Mod+Shift+K': 'searchCommands', 'Mod+U': 'attachFile',
      })) {
        expect(resolveKeymapAction(eventFor(key, mac), map, mac)).toBe(action);
      }
      const custom = effectiveKeymap({ openProject: [], selectProject: ['F6'], searchCommands: [], attachFile: ['F7'] }, mac);
      expect(resolveKeymapAction(eventFor('Mod+O', mac), custom, mac)).toBeNull();
      expect(resolveKeymapAction(eventFor('F6', mac), custom, mac)).toBe('selectProject');
      expect(resolveKeymapAction(eventFor('Mod+U', mac), custom, mac)).toBeNull();
      expect(resolveKeymapAction(eventFor('F7', mac), custom, mac)).toBe('attachFile');
    }
  });

  it('honors existing display settings and workspace cycle chords on both platforms', () => {
    for (const mac of [true, false]) {
      const map = effectiveKeymap({}, mac);
      expect(resolveKeymapAction(eventFor('Mod+Alt+L', mac), map, mac)).toBe('cycleDraftWorkspace');
      expect(resolveKeymapAction(eventFor('Mod+Shift+,', mac), map, mac)).toBe('openSettingsWindow');
      expect(resolveKeymapAction({ key: '<', code: 'Comma', shiftKey: true, metaKey: mac, ctrlKey: !mac }, map, mac))
        .toBe('openSettingsWindow');
      expect(defaultSwallowChords(mac).has('Mod+Alt+L')).toBe(false);
      const old = { commandPalette: ['Mod+Alt+L', 'Mod+Shift+,'] };
      expect(sanitizeKeymapOverrides(old, mac)).toEqual({ ...old, cycleDraftWorkspace: [], openSettingsWindow: [] });
      const custom = effectiveKeymap({ cycleDraftWorkspace: ['F7'], openSettingsWindow: [] }, mac);
      expect(resolveKeymapAction(eventFor('Mod+Shift+,', mac), custom, mac)).toBeNull();
      expect(resolveKeymapAction(eventFor('F7', mac), custom, mac)).toBe('cycleDraftWorkspace');
    }
  });

  it('resolves draft shortcuts without taking over Review, Browser or older custom assignments', () => {
    for (const mac of [true, false]) {
      const map = effectiveKeymap({}, mac);
      expect(resolveKeymapAction(eventFor('Mod+Alt+O', mac), map, mac)).toBe('selectDraftWorkspace');
      expect(resolveKeymapAction(eventFor('Mod+Alt+Shift+B', mac), map, mac)).toBe('chooseDraftBranch');
      expect(resolveKeymapAction(eventFor('Mod+Alt+B', mac), map, mac)).toBe(mac ? 'toggleReview' : 'toggleBrowser');
      expect(defaultSwallowChords(mac).has('Mod+Alt+O')).toBe(false);
      expect(defaultSwallowChords(mac).has('Mod+Alt+Shift+B')).toBe(false);
      const old = { commandPalette: ['Mod+Alt+O', 'Mod+Alt+Shift+B'] };
      const migrated = sanitizeKeymapOverrides(old, mac);
      expect(migrated).toEqual({ ...old, selectDraftWorkspace: [], chooseDraftBranch: [] });
      expect(sanitizeKeymapOverrides(migrated, mac)).toEqual(migrated);
      expect(resolveKeymapAction(eventFor('Mod+Alt+O', mac), effectiveKeymap(migrated, mac), mac)).toBe('commandPalette');
      expect(checkKeymapChord('Mod+Alt+O', 'newSession', null, {}, mac)).toMatchObject({
        kind: 'conflict', actionId: 'selectDraftWorkspace',
      });
    }
  });

  it('keeps worker navigation distinct from session, unread and tab shortcuts and preserves older bindings', () => {
    for (const mac of [true, false]) {
      const resolve = (chord: string, saved = {}) =>
        resolveKeymapAction(eventFor(chord, mac), effectiveKeymap(saved, mac), mac);
      expect(resolve('Mod+Alt+ArrowDown')).toBe('workerSessions');
      expect(resolve('Mod+Alt+ArrowUp')).toBe('parentSession');
      expect(resolve('Alt+ArrowDown')).toBe('nextSession');
      expect(resolve('Alt+Shift+ArrowUp')).toBe('previousUnseen');
      expect(resolve('Mod+Alt+ArrowRight')).toBe('nextTab');
      const saved = { commandPalette: ['Mod+Alt+ArrowDown', 'Mod+Alt+ArrowUp'] };
      const migrated = sanitizeKeymapOverrides(saved, mac);
      expect(migrated).toEqual({ ...saved, workerSessions: [], parentSession: [] });
      expect(resolve('Mod+Alt+ArrowUp', migrated)).toBe('commandPalette');
      expect(resolve('F7', { workerSessions: ['F7'] })).toBe('workerSessions');
      expect(resolve('Mod+Alt+ArrowUp', { parentSession: [] })).toBeNull();
      expect(checkKeymapChord('Mod+Alt+ArrowDown', 'parentSession', null, {}, mac)).toMatchObject({
        kind: 'conflict', actionId: 'workerSessions',
      });
    }
  });

  it('keeps panel and session close independent across overrides, collisions and upgrades', () => {
    for (const mac of [true, false]) {
      const resolve = (chord: string, saved = {}) =>
        resolveKeymapAction(eventFor(chord, mac), effectiveKeymap(saved, mac), mac);
      expect(resolve('Mod+W')).toBe('closeTab');
      expect(resolve('Mod+Alt+W')).toBe('closeSessionTab');
      expect(checkKeymapChord('Mod+Alt+W', 'closeTab', null, {}, mac)).toMatchObject({
        kind: 'conflict', actionId: 'closeSessionTab',
      });
      expect(checkKeymapChord('Mod+W', 'closeSessionTab', null, {}, mac)).toMatchObject({
        kind: 'conflict', actionId: 'closeTab',
      });
      const custom = sanitizeKeymapOverrides({ closeTab: ['F7'], closeSessionTab: ['F8'] }, mac);
      expect(resolve('F7', custom)).toBe('closeTab');
      expect(resolve('F8', custom)).toBe('closeSessionTab');
      expect(resolve('Mod+W', custom)).toBeNull();
      expect(resolve('Mod+Alt+W', custom)).toBeNull();
      expect(resolve('Mod+Alt+W', { closeSessionTab: [] })).toBeNull();
      for (const owner of ['closeTab', 'newSession']) {
        const saved = { [owner]: ['Mod+Alt+W'] };
        const migrated = sanitizeKeymapOverrides(saved, mac);
        expect(migrated).toEqual({ ...saved, closeSessionTab: [] });
        expect(sanitizeKeymapOverrides(migrated, mac)).toEqual(migrated);
        expect(resolve('Mod+Alt+W', migrated)).toBe(owner);
      }
    }
  });

  it('respects older custom assignments that overlap new defaults', () => {
    const saved = { openProject: ['Mod+Shift+O'], newSession: ['Mod+U'], quickOpen: ['Mod+Shift+K'] };
    for (const mac of [true, false]) {
      const migrated = sanitizeKeymapOverrides(saved, mac);
      expect(migrated).toEqual({ ...saved, selectProject: [], searchCommands: [], attachFile: [] });
      expect(sanitizeKeymapOverrides(migrated, mac)).toEqual(migrated);
    }
  });
});

it('creates terminal tabs via the physical Ctrl+Alt chord and protects terminal-native keys', () => {
  for (const mac of [true, false]) {
    const initial = effectiveKeymap({}, mac);
    const ctrlAltT = eventFor('Ctrl+Alt+T', mac);
    expect(resolveKeymapAction(ctrlAltT, initial, mac)).toBe('newTerminal');
    expect(resolveKeymapAction(eventFor('Mod+J', mac), initial, mac)).toBe('toggleTerminal');
    const rebound = effectiveKeymap({ newTerminal: ['F8'] }, mac);
    expect(resolveKeymapAction(ctrlAltT, rebound, mac)).toBeNull();
    expect(resolveKeymapAction(eventFor('F8', mac), rebound, mac)).toBe('newTerminal');
    expect(effectiveKeymap({ newTerminal: [] }, mac).bindings.newTerminal).toEqual([]);
    for (const key of ['Ctrl+C', 'Ctrl+D', 'Ctrl+V', 'Ctrl+F', 'Ctrl+Shift+C', 'Ctrl+Shift+V']) {
      expect(validateChordForBinding(key, mac, 'newTerminal')).not.toBeNull();
    }
  }
});

it('scopes session match bindings and preserves Stop, editing and local Find across rebinds', () => {
  for (const mac of [true, false]) {
    const saved = sanitizeKeymapOverrides({ findNext: ['Shift+F3'], findPrevious: ['F3'] }, mac);
    expect(saved).toEqual({ findNext: ['Shift+F3'], findPrevious: ['F3'] });
    const custom = effectiveKeymap(saved, mac);
    const off = effectiveKeymap({ findNext: [], findPrevious: [] }, mac);
    for (const chord of ['Mod+G', 'Mod+Shift+G', 'Ctrl+G', 'Ctrl+Shift+G']) {
      const event = eventFor(chord, mac);
      expect(sessionFindStep(event, custom)).toBeNull();
      expect(sessionFindStep(event, off)).toBeNull();
      expect(resolveKeymapAction(event, custom)).toBeNull();
      expect(matchesFixedFindNext(event, mac) || matchesFixedFindPrevious(event, mac)).toBe(true);
      expect(checkKeymapChord(chord, 'commandPalette', 0, { findNext: [], findPrevious: [] }, mac)?.kind).toBe('reserved');
    }
    expect(matchesFixedStopTurn(eventFor('Ctrl+G', mac), mac)).toBe(true);
    expect(sessionFindStep(eventFor('Shift+F3', mac), custom)).toBe(1);
    expect(sessionFindStep(eventFor('F3', mac), custom)).toBe(-1);
    expect(resolveKeymapAction(eventFor('F3', mac), custom)).toBeNull();
    expect(checkKeymapChord('F3', 'quickOpen', 0, saved, mac)?.kind).toBe('conflict');
    for (const id of ['findNext', 'findPrevious'] as const) {
      for (const chord of ['Enter', 'Shift+Enter', 'Alt+ArrowUp', 'Ctrl+Alt+A', 'Mod+X', 'Mod+C', 'Mod+V', 'Mod+Z']) {
        expect(validateChordForBinding(chord, mac, id), chord).not.toBeNull();
      }
    }
  }
});
