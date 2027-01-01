// Typed, validated UI preferences persisted in localStorage (T9 + T10 + T40 + T69 + T99).
//
// Presentation-only settings that apply immediately and survive restarts:
// spellcheck, the default auto-accept fallback for chats, colour scheme
// (Dark / Light / System), UI zoom (90–120%), reduce motion (System/On/Off),
// UI & code font
// stacks, terminal shell + font size (T96), terminal font family / line
// height / cursor style + blink (T109), terminal color palette (T114), desktop notification toggles
// (Agent/Permissions/Questions/Errors), per-event sound choices (Agent/
// Permissions/Questions/Errors → pack/default/soft/crisp/none, T99) + the
// Interface toggle, the
// question submit key (Enter / Mod+Enter, T69), sound pack + master volume
// (T40), theme preset (T40), hidden model ids and the model picker's
// favourite ids (T18).
// Backend config and permissions remain the source of truth for anything
// security/model-related; nothing here is read by the Rust host.
//
// Storage is defensive: a missing/corrupt/partial value falls back field by
// field, and a failing storage backend never breaks the app.

import { historyKey } from './historyNamespace';
import { LEGACY_PREFERENCES_NAME, PREFERENCES_NAME } from './theme';
import { COMPACT, timelineDetail, type TimelineDetail } from './timelineDetail';
import type { TurnTokenMode } from './turnTokens';
import type { ModelDto } from '../contract';
import { normalizePresets, type ModelPreset } from './modelPresets';
import { normalizeTextRendering, resolveTextRendering, type TextRendering } from './textRendering';
import {
  KEYMAP_ACTIONS,
  effectiveKeymap,
  sanitizeKeymapOverrides,
  type KeymapOverrides,
} from './keymap';
import { HARD_MAX_OPEN_TABS, normalizeActiveTabId, normalizeOpenTabs, type OpenTab } from './tabs';
import { parseSnoozes, type SnoozedTab } from './tabSnooze';
import {
  DEFAULT_THEME_PRESET,
  normalizeThemePreset,
  resolveScheme,
  type ThemePresetId,
} from './themes';
import { applyDocumentTheme } from './themePreview';
import {
  DEFAULT_SOUND_PACK,
  DEFAULT_SOUND_VOLUME,
  SOUND_EVENT_KINDS,
  clampSoundVolume,
  normalizeSoundChoice,
  normalizeSoundPack,
  type SoundChoices,
  type SoundEventKind,
  type SoundPackId,
} from './sounds';
import {
  DEFAULT_TERMINAL_SHELL,
  TERMINAL_FONT_SIZE_DEFAULT,
  normalizeTerminalFontSize,
  normalizeTerminalShell,
  type TerminalShellId,
} from './terminalSettings';
import {
  DEFAULT_TERMINAL_CURSOR_BLINK,
  DEFAULT_TERMINAL_CURSOR_STYLE,
  DEFAULT_TERMINAL_FONT_FAMILY,
  TERMINAL_LINE_HEIGHT_DEFAULT,
  normalizeTerminalCursorBlink,
  normalizeTerminalCursorStyle,
  normalizeTerminalFontFamily,
  normalizeTerminalLineHeight,
  type TerminalCursorStyle,
  type TerminalFontFamilyId,
} from './terminalAppearance';
import {
  DEFAULT_TERMINAL_PALETTE,
  normalizeTerminalPalette,
  type TerminalPalettePreference,
} from './terminalPalette';

export type { TerminalShellId } from './terminalSettings';
export type { TerminalCursorStyle, TerminalFontFamilyId } from './terminalAppearance';
export type { TerminalPalettePreference } from './terminalPalette';

export type ColorSchemePref = 'dark' | 'light' | 'system';
export type ScreenReaderPref = 'auto' | 'on' | 'off';
export type ReduceMotionPref = 'system' | 'on' | 'off';
export type ZoomPercent = 90 | 100 | 110 | 120;
export type UiFontId = 'system' | 'sans' | 'serif';
export type CodeFontId = 'system' | 'menlo' | 'sfmono' | 'consolas' | 'courier';
export type TimelineWidth = 'focused' | 'comfortable' | 'wide';
export const TIMELINE_WIDTH_OPTIONS: ReadonlyArray<readonly [TimelineWidth, string]> = [
  ['focused', 'Focused'],
  ['comfortable', 'Comfortable'],
  ['wide', 'Wide'],
];
/**
 * T22 + T66 interface layout: current sidebar + tabs (default), OpenCode-style
 * Top tabs, or Inbox — the sidebar sorts sessions by what needs you.
 */
export type InterfaceLayout = 'side' | 'top' | 'inbox';
/**
 * T55 follow-up behavior while the agent works: **Steer** (default, OpenCode's
 * default) injects the prompt into the running turn at the next step boundary;
 * **Queue** parks it in the follow-up queue to run after the turn. The
 * alternate chord (Alt+Enter) always does the other one.
 */
export type FollowUpBehavior = 'steer' | 'queue';
/**
 * T69 (OpenCode `general.questionSubmitKey`): which Enter submits the agent's
 * question form. `enter` (default) — Enter submits and Shift+Enter adds a
 * newline / selects a focused choice. `modEnter` — Mod+Enter (⌘Enter on
 * macOS, Ctrl+Enter elsewhere) submits, while plain Enter selects a focused
 * choice or adds a newline in the custom answer. Mod+Enter always submits in
 * both modes.
 */
export type QuestionSubmitKey = 'enter' | 'modEnter';

export interface UiPreferences extends TimelineDetail {
  /** Enable browser spellcheck on the composer textarea (default ON). */
  spellcheck: boolean;
  /**
   * T60: fallback access mode for chats that have no explicit per-chat choice
   * (`true` = Accept all, `false` = Ask). Per-chat overrides live in
   * `truongcode.ui.accessModes.v1` and are never overwritten by this pref.
   * Global Deny rules stay absolute.
   */
  autoAcceptPermissions: boolean;
  /** T55: what Enter does while a turn runs — steer the running turn (default) or queue a follow-up. */
  followUpBehavior: FollowUpBehavior;
  /** Empty Enter can open a review. It never submits an item itself. */
  reviewQueuedOnEnter: boolean;
  /** T69: key that submits the agent question dock — Enter (default) or Mod+Enter. */
  questionSubmitKey: QuestionSubmitKey;
  /** Local reading options for the transcript and its composer. */
  timelineWidth: TimelineWidth;
  highReadability: boolean;
  wrapCodeBlocks: boolean;
  /** Wrap the workspace source viewer independently of transcript code. */
  wrapFileLines: boolean;
  /** Prose in source mode has a separate wrapping choice. */
  wrapProseLines: boolean;
  foldUserMessages: boolean;
  scrollToBottomOnSubmit: boolean;
  /** Opt in to keeping primary chat reading positions after a restart. */
  rememberTranscriptPosition: boolean;
  findPreviews: boolean;
  /** Show a local summary of successful web tools after a turn finishes. */
  showSources: boolean;
  turnTokens: TurnTokenMode;
  /** Dark (default), Light, or System (follows prefers-color-scheme live). */
  colorScheme: ColorSchemePref;
  /** Curated dark-scheme palette (T40): default / midnight / graphite / warm. Light uses Daylight. */
  themePreset: ThemePresetId;
  /** Whole-shell zoom percentage. */
  zoom: ZoomPercent;
  /** Allow trackpad pinch and Ctrl + wheel to change the saved interface scale. */
  pinchZoom: boolean;
  /** System follows prefers-reduced-motion; On disables animations app-wide; Off allows them. */
  reduceMotion: ReduceMotionPref;
  /** Optional turn cues and screen-reader keyboard navigation. */
  screenReader: ScreenReaderPref;
  /** Interface font stack (System/Sans/Serif). */
  uiFont: UiFontId;
  /** Code font stack (System Mono/Menlo/SF Mono/Consolas/Courier New). */
  codeFont: CodeFontId;
  /** Local rendering preference. The current WebView may fall back to Default. */
  textRendering: TextRendering;
  /** T96: curated shell for new terminal tabs (`default` = `$SHELL`; open tabs keep theirs). */
  terminalShell: TerminalShellId;
  /** Child-local Windows shell integration. Each switch merges independently. */
  terminalPwshMarks: boolean;
  terminalPowerShellMarks: boolean;
  terminalCmdMarks: boolean;
  terminalGitBashMarks: boolean;
  terminalWslMarks: boolean;
  /** T96: xterm font size in px (11–20; applied live to open terminals). */
  terminalFontSize: number;
  /** T109: curated terminal font family id (`system` keeps the current mono stack). */
  terminalFontFamily: TerminalFontFamilyId;
  /** T109: xterm line-height multiplier (1.0–1.6, default 1.2 = previous value). */
  terminalLineHeight: number;
  /** T109: xterm cursor style (bar default = previous value; block/underline). */
  terminalCursorStyle: TerminalCursorStyle;
  /** T109: blink the xterm cursor (default true = previous value). */
  terminalCursorBlink: boolean;
  /** Use the Windows clipboard gesture instead of shell quoted insert. */
  terminalCtrlVPaste: boolean;
  /** macOS terminals use Option as Meta unless keyboard layout input is preferred. */
  terminalOptionMeta: boolean;
  /** T114: curated terminal color palette (`auto` = follow the app scheme/preset). */
  terminalPalette: TerminalPalettePreference;
  /** Desktop notification toggles — only fire while the app is unfocused/hidden. */
  notifyAgent: boolean;
  notifyPermissions: boolean;
  notifyQuestions: boolean;
  notifyErrors: boolean;
  /**
   * T99: per-event synthesized chime choice — `'pack'` follows `soundPack`,
   * `'default' | 'soft' | 'crisp'` pins that built-in pack for the event, and
   * `'none'` is silent. Legacy boolean sound toggles (T9–T98) migrate here on
   * load: `false` → `'none'`, `true`/missing → `'pack'`.
   */
  soundByEvent: SoundChoices;
  /** Interface chime toggle (T10); when on it follows the master `soundPack`. */
  soundInterface: boolean;
  /** Synthesized chime pack (T40): default / soft / crisp. */
  soundPack: SoundPackId;
  /** Master chime volume 0–100 (T40); 0 mutes, 100 = original loudness. */
  soundVolume: number;
  /** Model ids hidden from the composer model picker. */
  hiddenModels: string[];
  /** Model ids starred in the searchable model picker (T18); shown as a Favourites section. */
  favouriteModels: string[];
  modelPresets: ModelPreset[];
  /** T22/T66 interface layout: Side tabs (default), Top tabs (no sidebar) or Inbox (status-sorted sidebar). */
  interfaceLayout: InterfaceLayout;
  /** In Inbox, leave unread-only chats in their ordinary groups. */
  inboxNeedsAttentionOnly: boolean;
  /** T22 sidebar visibility in Side tabs (toggled with ⇧⌘B; persists). Inbox always keeps its sidebar. */
  sidebarVisible: boolean;
  /** Opt in to remembering the safe side panel in each workspace chat. */
  rememberChatPanels: boolean;
  /** Local foreground returns. Store alongside open tabs so a close is atomic. */
  snoozeTabs: boolean;
  snoozedTabs: SnoozedTab[];
  /** Keep the Windows workbench in the notification area after a close. */
  closeToTray: boolean;
  /** T22 open session tabs (id + sessionId; duplicates share a sessionId), max 15. */
  openTabs: OpenTab[];
  /** T22 active tab id (must reference an open tab, else null). */
  activeTabId: string | null;
  /**
   * T39 editable keybindings: per-action chord overrides (`[]` = unbound).
   * Only actions whose effective bindings differ from the platform defaults
   * are stored; validated + canonicalized against the platform on load.
   */
  keymapOverrides: KeymapOverrides;
}

/**
 * T99: preferences schema v2. v1 (T9–T98) stored per-event boolean sound
 * toggles (`soundAgent`…`soundErrors`); `loadPreferences` migrates a legacy v1
 * blob into v2 (legacy toggles → `soundByEvent`) and writes the migrated blob
 * to the v2 key. Every other field keeps its existing validation/defaults.
 */
export const PREFS_STORAGE_KEY = historyKey(PREFERENCES_NAME);
/** Read-only migration source for T9–T98 preferences (never written). */
export const LEGACY_PREFS_STORAGE_KEY = historyKey(LEGACY_PREFERENCES_NAME);

export const DEFAULT_PREFERENCES: UiPreferences = {
  spellcheck: true,
  autoAcceptPermissions: false,
  followUpBehavior: 'steer',
  reviewQueuedOnEnter: false,
  questionSubmitKey: 'enter',
  ...COMPACT,
  timelineWidth: 'comfortable',
  highReadability: false,
  wrapCodeBlocks: false,
  wrapFileLines: false,
  wrapProseLines: true,
  foldUserMessages: true,
  scrollToBottomOnSubmit: true,
  rememberTranscriptPosition: false,
  findPreviews: false,
  showSources: false,
  turnTokens: 'off',
  colorScheme: 'dark',
  themePreset: DEFAULT_THEME_PRESET,
  zoom: 100,
  pinchZoom: true,
  reduceMotion: 'system',
  screenReader: 'auto',
  uiFont: 'system',
  codeFont: 'system',
  textRendering: 'default',
  terminalShell: DEFAULT_TERMINAL_SHELL,
  terminalPwshMarks: false,
  terminalPowerShellMarks: false,
  terminalCmdMarks: false,
  terminalGitBashMarks: false,
  terminalWslMarks: false,
  terminalFontSize: TERMINAL_FONT_SIZE_DEFAULT,
  terminalFontFamily: DEFAULT_TERMINAL_FONT_FAMILY,
  terminalLineHeight: TERMINAL_LINE_HEIGHT_DEFAULT,
  terminalCursorStyle: DEFAULT_TERMINAL_CURSOR_STYLE,
  terminalCursorBlink: DEFAULT_TERMINAL_CURSOR_BLINK,
  terminalCtrlVPaste: false,
  terminalOptionMeta: true,
  terminalPalette: DEFAULT_TERMINAL_PALETTE,
  notifyAgent: true,
  notifyPermissions: true,
  notifyQuestions: true,
  notifyErrors: false,
  soundByEvent: { agent: 'pack', permissions: 'pack', questions: 'pack', errors: 'pack' },
  soundInterface: false,
  soundPack: DEFAULT_SOUND_PACK,
  soundVolume: DEFAULT_SOUND_VOLUME,
  hiddenModels: [],
  favouriteModels: [],
  modelPresets: [],
  interfaceLayout: 'side',
  inboxNeedsAttentionOnly: false,
  sidebarVisible: true,
  rememberChatPanels: false,
  snoozeTabs: false,
  snoozedTabs: [],
  closeToTray: false,
  openTabs: [],
  activeTabId: null,
  keymapOverrides: {},
};

export const INTERFACE_LAYOUT_OPTIONS: ReadonlyArray<readonly [InterfaceLayout, string]> = [
  ['side', 'Side tabs'],
  ['top', 'Top tabs'],
  ['inbox', 'Inbox'],
];

/** T66 Preferences copy: OpenCode's Inbox description, covering all three layouts. */
export const INTERFACE_LAYOUT_NOTE =
  'Side tabs, top tabs, or Inbox — the sidebar sorts sessions by what needs you.';

/** True for layouts that render the sidebar (Side tabs and Inbox). */
export function interfaceLayoutHasSidebar(layout: InterfaceLayout): boolean {
  return layout !== 'top';
}

/** T55 Preferences → Follow-up behavior options (Steer first = default). */
export const FOLLOW_UP_BEHAVIOR_OPTIONS: ReadonlyArray<readonly [FollowUpBehavior, string]> = [
  ['steer', 'Steer'],
  ['queue', 'Queue'],
];

/** T55 short hint under the Follow-up behavior segmented control. */
export const FOLLOW_UP_BEHAVIOR_NOTE = 'Enter while busy. Alt+Enter does the other.';

/**
 * T69 Preferences → "Submit question answers with" options. OpenCode labels
 * the second choice by its chord (`⌘Enter` on macOS, `Ctrl+Enter` elsewhere).
 */
export function questionSubmitKeyOptions(
  isMac: boolean,
): ReadonlyArray<readonly [QuestionSubmitKey, string]> {
  return [
    ['enter', 'Enter'],
    ['modEnter', isMac ? '⌘Enter' : 'Ctrl+Enter'],
  ];
}

/** T69 short hint under the submit-key segmented control. */
export function questionSubmitKeyNote(pref: QuestionSubmitKey, isMac: boolean): string {
  if (pref === 'modEnter') {
    return `${isMac ? '⌘' : 'Ctrl+'}Enter submits. Enter selects a choice or adds a newline.`;
  }
  return 'Enter submits. Shift+Enter adds a newline.';
}

export const ZOOM_OPTIONS: ReadonlyArray<readonly [ZoomPercent, string]> = [
  [90, '90%'],
  [100, '100%'],
  [110, '110%'],
  [120, '120%'],
];

export const SCREEN_READER_OPTIONS: ReadonlyArray<readonly [ScreenReaderPref, string]> = [
  ['auto', 'Auto'],
  ['on', 'On'],
  ['off', 'Off'],
];

export const REDUCE_MOTION_OPTIONS: ReadonlyArray<readonly [ReduceMotionPref, string]> = [
  ['system', 'System'],
  ['on', 'On'],
  ['off', 'Off'],
];

export const COLOR_SCHEME_OPTIONS: ReadonlyArray<readonly [ColorSchemePref, string]> = [
  ['dark', 'Dark'],
  ['light', 'Light'],
  ['system', 'System'],
];

export const COLOR_SCHEME_NOTE =
  'System follows OS appearance.';

export const UI_FONT_OPTIONS: ReadonlyArray<readonly [UiFontId, string]> = [
  ['system', 'System'],
  ['sans', 'Sans'],
  ['serif', 'Serif'],
];

export const UI_FONT_STACKS: Record<UiFontId, string> = {
  system: "-apple-system, BlinkMacSystemFont, 'Segoe UI', sans-serif",
  sans: "'Helvetica Neue', Helvetica, Arial, sans-serif",
  serif: "Georgia, 'Times New Roman', Times, serif",
};

export const CODE_FONT_OPTIONS: ReadonlyArray<readonly [CodeFontId, string]> = [
  ['system', 'System Mono'],
  ['menlo', 'Menlo'],
  ['sfmono', 'SF Mono'],
  ['consolas', 'Consolas'],
  ['courier', 'Courier New'],
];

export const CODE_FONT_STACKS: Record<CodeFontId, string> = {
  system: 'ui-monospace, SFMono-Regular, Consolas, monospace',
  menlo: "Menlo, Monaco, 'Courier New', monospace",
  sfmono: "'SF Mono', ui-monospace, Menlo, monospace",
  consolas: "Consolas, 'Courier New', monospace",
  courier: "'Courier New', Courier, monospace",
};

export function uiFontStack(id: UiFontId): string {
  return UI_FONT_STACKS[id];
}

export function codeFontStack(id: CodeFontId): string {
  return CODE_FONT_STACKS[id];
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function normalizeModelIds(value: unknown): string[] {
  if (!Array.isArray(value)) return [];
  const seen = new Set<string>();
  const result: string[] = [];
  for (const entry of value) {
    if (typeof entry !== 'string') continue;
    const id = entry.trim();
    if (id.length === 0 || seen.has(id)) continue;
    seen.add(id);
    result.push(id);
  }
  return result;
}

function boolOr(value: unknown, fallback: boolean): boolean {
  return typeof value === 'boolean' ? value : fallback;
}

/** T9–T98 per-event boolean sound toggles, in event order. */
const LEGACY_SOUND_TOGGLES: Readonly<Record<SoundEventKind, string>> = {
  agent: 'soundAgent',
  permissions: 'soundPermissions',
  questions: 'soundQuestions',
  errors: 'soundErrors',
};

/**
 * T99: resolve the stored per-event sound choices.
 *
 * - A well-formed `soundByEvent` entry always wins; an invalid value for an
 *   explicitly present kind clamps to `'pack'` (the default) — corrupt data
 *   never silently falls back to a legacy toggle or throws.
 * - Kinds absent from `soundByEvent` (or a missing/non-object map) migrate the
 *   legacy T9–T98 boolean toggle: `false` → `'none'`, `true`/missing/other →
 *   `'pack'`.
 * - Unknown keys in `soundByEvent` are dropped; the result always contains
 *   exactly the four event kinds.
 */
function parseSoundByEvent(raw: Record<string, unknown>): SoundChoices {
  const explicit = isRecord(raw.soundByEvent) ? raw.soundByEvent : null;
  const choices = {} as SoundChoices;
  for (const kind of SOUND_EVENT_KINDS) {
    if (explicit !== null && Object.prototype.hasOwnProperty.call(explicit, kind)) {
      choices[kind] = normalizeSoundChoice(explicit[kind]);
    } else {
      choices[kind] = raw[LEGACY_SOUND_TOGGLES[kind]] === false ? 'none' : 'pack';
    }
  }
  return choices;
}

/**
 * Validate arbitrary parsed JSON into preferences, falling back per field.
 * Unknown keys are ignored; unknown enum/zoom values fall back to defaults;
 * hiddenModels / favouriteModels keep only unique non-empty ids; keymap
 * overrides are validated per platform (malformed/reserved/conflicting entries
 * are ignored per action so that action falls back to its defaults).
 * T99: `soundByEvent` validates each event choice (invalid → `'pack'`), drops
 * unknown keys, and migrates legacy `soundAgent`…`soundErrors` booleans when
 * the new map is absent; legacy toggle fields are not kept on the result.
 * `isMac` only affects keymap chord canonicalization; callers may pass it
 * explicitly for deterministic tests.
 */
export function parsePreferences(raw: unknown, isMac = detectMacForPreferences()): UiPreferences {
  if (!isRecord(raw)) return defaultPreferences();
  const zoomOk = ZOOM_OPTIONS.some(([value]) => value === raw.zoom);
  const schemeOk = raw.colorScheme === 'dark' || raw.colorScheme === 'light' || raw.colorScheme === 'system';
  const uiFontOk = UI_FONT_OPTIONS.some(([value]) => value === raw.uiFont);
  const codeFontOk = CODE_FONT_OPTIONS.some(([value]) => value === raw.codeFont);
  const layoutOk =
    raw.interfaceLayout === 'side' ||
    raw.interfaceLayout === 'top' ||
    raw.interfaceLayout === 'inbox';
  const followUpOk = raw.followUpBehavior === 'steer' || raw.followUpBehavior === 'queue';
  const submitKeyOk = raw.questionSubmitKey === 'enter' || raw.questionSubmitKey === 'modEnter';
  // T73: restore up to the hard ceiling (20) so a legacy 15-tab list survives
  // the upgrade; the auto-managed soft cap (8) trims LRU tabs on the next open.
  const openTabs = normalizeOpenTabs(raw.openTabs).slice(0, HARD_MAX_OPEN_TABS);
  const activeTabId = normalizeActiveTabId(openTabs, raw.activeTabId);
  // T99: per-event sound choices (new map wins, else legacy toggles, else pack).
  const soundByEvent = parseSoundByEvent(raw);
  return {
    spellcheck: boolOr(raw.spellcheck, DEFAULT_PREFERENCES.spellcheck),
    autoAcceptPermissions: boolOr(raw.autoAcceptPermissions, DEFAULT_PREFERENCES.autoAcceptPermissions),
    // T55: missing/corrupt values fall back to the OpenCode default (Steer).
    followUpBehavior: followUpOk
      ? (raw.followUpBehavior as FollowUpBehavior)
      : DEFAULT_PREFERENCES.followUpBehavior,
    reviewQueuedOnEnter: raw.reviewQueuedOnEnter === true,
    // T69: missing/corrupt values fall back to the OpenCode default (Enter).
    questionSubmitKey: submitKeyOk
      ? (raw.questionSubmitKey as QuestionSubmitKey)
      : DEFAULT_PREFERENCES.questionSubmitKey,
    ...timelineDetail(raw),
    timelineWidth: TIMELINE_WIDTH_OPTIONS.find(([id]) => id === raw.timelineWidth)?.[0]
      ?? DEFAULT_PREFERENCES.timelineWidth,
    highReadability: raw.highReadability === true,
    wrapCodeBlocks: boolOr(raw.wrapCodeBlocks, DEFAULT_PREFERENCES.wrapCodeBlocks),
    wrapFileLines: boolOr(raw.wrapFileLines, DEFAULT_PREFERENCES.wrapFileLines),
    wrapProseLines: boolOr(Object.hasOwn(raw, 'wrapProseLines') ? raw.wrapProseLines : raw.wrapFileLines,
      DEFAULT_PREFERENCES.wrapProseLines),
    foldUserMessages: boolOr(raw.foldUserMessages, DEFAULT_PREFERENCES.foldUserMessages),
    scrollToBottomOnSubmit: boolOr(raw.scrollToBottomOnSubmit, DEFAULT_PREFERENCES.scrollToBottomOnSubmit),
    rememberTranscriptPosition: raw.rememberTranscriptPosition === true,
    findPreviews: boolOr(raw.findPreviews, DEFAULT_PREFERENCES.findPreviews),
    showSources: raw.showSources === true,
    turnTokens: raw.turnTokens === 'summary' || raw.turnTokens === 'detailed' ? raw.turnTokens : 'off',
    colorScheme: schemeOk ? (raw.colorScheme as ColorSchemePref) : DEFAULT_PREFERENCES.colorScheme,
    // T40: unknown/corrupt presets & packs fall back to Default; volume clamps to 0–100.
    themePreset: normalizeThemePreset(raw.themePreset),
    zoom: zoomOk ? (raw.zoom as ZoomPercent) : DEFAULT_PREFERENCES.zoom,
    pinchZoom: typeof raw.pinchZoom === 'boolean' ? raw.pinchZoom : DEFAULT_PREFERENCES.pinchZoom,
    reduceMotion:
      raw.reduceMotion === 'on' || raw.reduceMotion === 'off' || raw.reduceMotion === 'system'
        ? raw.reduceMotion
        : DEFAULT_PREFERENCES.reduceMotion,
    screenReader: raw.screenReader === 'on' || raw.screenReader === 'off'
      ? raw.screenReader : DEFAULT_PREFERENCES.screenReader,
    uiFont: uiFontOk ? (raw.uiFont as UiFontId) : DEFAULT_PREFERENCES.uiFont,
    codeFont: codeFontOk ? (raw.codeFont as CodeFontId) : DEFAULT_PREFERENCES.codeFont,
    textRendering: normalizeTextRendering(raw.textRendering),
    // T96: unknown shells fall back to Default ($SHELL); font sizes clamp to 11–20.
    terminalShell: normalizeTerminalShell(raw.terminalShell),
    terminalPwshMarks: raw.terminalPwshMarks === true,
    terminalPowerShellMarks: raw.terminalPowerShellMarks === true,
    terminalCmdMarks: raw.terminalCmdMarks === true,
    terminalGitBashMarks: raw.terminalGitBashMarks === true,
    terminalWslMarks: raw.terminalWslMarks === true,
    terminalFontSize: normalizeTerminalFontSize(raw.terminalFontSize),
    // T109: curated font ids, clamped/quantized 1.0–1.6 line height, validated
    // cursor style and strict boolean blink; missing/corrupt → current defaults.
    terminalFontFamily: normalizeTerminalFontFamily(raw.terminalFontFamily),
    terminalLineHeight: normalizeTerminalLineHeight(raw.terminalLineHeight),
    terminalCursorStyle: normalizeTerminalCursorStyle(raw.terminalCursorStyle),
    terminalCursorBlink: normalizeTerminalCursorBlink(raw.terminalCursorBlink),
    terminalCtrlVPaste: raw.terminalCtrlVPaste === true,
    terminalOptionMeta: raw.terminalOptionMeta !== false,
    // T114: only curated palette ids round-trip; missing/corrupt → `auto`.
    terminalPalette: normalizeTerminalPalette(raw.terminalPalette),
    notifyAgent: boolOr(raw.notifyAgent, DEFAULT_PREFERENCES.notifyAgent),
    notifyPermissions: boolOr(raw.notifyPermissions, DEFAULT_PREFERENCES.notifyPermissions),
    notifyQuestions: boolOr(raw.notifyQuestions, DEFAULT_PREFERENCES.notifyQuestions),
    notifyErrors: boolOr(raw.notifyErrors, DEFAULT_PREFERENCES.notifyErrors),
    soundByEvent,
    soundInterface: boolOr(raw.soundInterface, DEFAULT_PREFERENCES.soundInterface),
    soundPack: normalizeSoundPack(raw.soundPack),
    soundVolume: clampSoundVolume(raw.soundVolume ?? DEFAULT_PREFERENCES.soundVolume),
    hiddenModels: normalizeModelIds(raw.hiddenModels),
    favouriteModels: normalizeModelIds(raw.favouriteModels),
    modelPresets: normalizePresets(raw.modelPresets),
    interfaceLayout: layoutOk ? (raw.interfaceLayout as InterfaceLayout) : DEFAULT_PREFERENCES.interfaceLayout,
    inboxNeedsAttentionOnly: raw.inboxNeedsAttentionOnly === true,
    sidebarVisible: boolOr(raw.sidebarVisible, DEFAULT_PREFERENCES.sidebarVisible),
    rememberChatPanels: boolOr(raw.rememberChatPanels, DEFAULT_PREFERENCES.rememberChatPanels),
    snoozeTabs: raw.snoozeTabs === true,
    snoozedTabs: raw.snoozeTabs === true ? parseSnoozes(raw.snoozedTabs, openTabs) : [],
    closeToTray: raw.closeToTray === true,
    openTabs,
    activeTabId,
    keymapOverrides: sanitizeKeymapOverrides(raw.keymapOverrides, isMac),
  };
}

/** A fresh copy of the defaults (arrays are never shared with callers). */
export function defaultPreferences(): UiPreferences {
  return {
    ...DEFAULT_PREFERENCES,
    soundByEvent: { ...DEFAULT_PREFERENCES.soundByEvent },
    hiddenModels: [],
    favouriteModels: [],
    modelPresets: [],
    openTabs: [],
    snoozedTabs: [],
    keymapOverrides: {},
  };
}

/** Minimal storage surface so tests and non-browser callers can inject one. */
export interface PreferenceStorage {
  getItem: (key: string) => string | null;
  setItem: (key: string, value: string) => void;
}

function defaultStorage(): PreferenceStorage | null {
  try {
    if (typeof window === 'undefined' || window.localStorage === undefined) return null;
    return window.localStorage;
  } catch {
    return null;
  }
}

/**
 * Platform probe for keymap chord canonicalization while loading preferences.
 * Kept local so the preferences module stays free of other UI imports; the
 * Settings Shortcuts editor and App use the same user-agent test.
 */
function detectMacForPreferences(): boolean {
  try {
    if (typeof navigator === 'undefined') return false;
    return /Mac/i.test(navigator.userAgent || '');
  } catch {
    return false;
  }
}

function parseStoredPreferences(
  storage: PreferenceStorage,
  key: string,
  raw: string | null,
  isMac: boolean,
): UiPreferences | null {
  try {
    if (raw === null || raw.trim().length === 0) return null;
    const record: unknown = JSON.parse(raw);
    const parsed = parsePreferences(record, isMac);
    if (key === PREFS_STORAGE_KEY && isRecord(record) && record.snoozedTabs !== undefined &&
        JSON.stringify(record.snoozedTabs) !== JSON.stringify(parsed.snoozedTabs)) {
      // Remove expired, malformed and already-open receipts even on a
      // read-only launch. Keep unrelated settings untouched.
      try {
        if (storage.getItem(key) === raw) {
          storage.setItem(key, JSON.stringify({ ...record, snoozedTabs: parsed.snoozedTabs }));
        }
      } catch { /* A denied write still leaves clean in-memory preferences. */ }
    }
    return parsed;
  } catch {
    return null;
  }
}

/**
 * Load validated preferences from localStorage (defaults on missing/corrupt/
 * errors).
 *
 * T99: reads the v2 key first. When only the legacy v1 blob exists (T9–T98) it
 * is parsed — legacy sound toggles migrate to `soundByEvent` — and the migrated
 * v2 blob is written best-effort so later loads use the new key. The v1 blob is
 * left untouched. A corrupt v2 blob falls back to v1 when present, else
 * defaults. A failing storage backend never breaks the app.
 */
export function loadPreferences(
  storage: PreferenceStorage | null = defaultStorage(),
  isMac = detectMacForPreferences(),
): UiPreferences {
  if (storage === null) return defaultPreferences();
  try {
    const raw = storage.getItem(PREFS_STORAGE_KEY);
    const current = parseStoredPreferences(storage, PREFS_STORAGE_KEY, raw, isMac);
    if (current !== null) return current;
    const legacy = parseStoredPreferences(storage, LEGACY_PREFS_STORAGE_KEY, storage.getItem(LEGACY_PREFS_STORAGE_KEY), isMac);
    if (legacy === null) return defaultPreferences();
    // A damaged v2 record may have revoked a legacy grant. Recover the
    // display choices, but only a clean first migration can bring a grant.
    if (raw !== null) legacy.autoAcceptPermissions = false;
    // A second window may already have migrated and edited the settings.
    const latest = storage.getItem(PREFS_STORAGE_KEY);
    if (latest !== raw) return parseStoredPreferences(storage, PREFS_STORAGE_KEY, latest, isMac) ?? defaultPreferences();
    try {
      storage.setItem(PREFS_STORAGE_KEY, JSON.stringify(legacy));
    } catch {
      // Keep the presentation settings even when the store is read-only.
      legacy.autoAcceptPermissions = false;
    }
    return legacy;
  } catch {
    return defaultPreferences();
  }
}

export type SaveShortcuts = (
  patch: Pick<UiPreferences, 'keymapOverrides'>,
  expected: KeymapOverrides,
) => void | 'stale' | 'failed';

/** Read the latest stored preferences and change only the reviewed bindings
 * in one synchronous write. Never apply half a move or overwrite newer keys.
 * Return the canonical map for the UI only after storage accepts the write. */
export function saveShortcutEdit(
  current: UiPreferences,
  expected: KeymapOverrides,
  requested: KeymapOverrides,
  storage: PreferenceStorage | null = defaultStorage(),
  isMac = detectMacForPreferences(),
): KeymapOverrides | 'stale' | 'failed' {
  if (!storage) return 'failed';
  try {
    const before = sanitizeKeymapOverrides(expected, isMac);
    const stamp = JSON.stringify(before);
    const version = (keys: unknown) => JSON.stringify(sanitizeKeymapOverrides(keys, isMac));
    if (version(current.keymapOverrides) !== stamp) return 'stale';
    const raw = storage.getItem(PREFS_STORAGE_KEY);
    if (raw === null && (Object.keys(before).length || storage.getItem(LEGACY_PREFS_STORAGE_KEY) !== null)) {
      return 'stale';
    }
    const stored: unknown = raw === null ? {} : JSON.parse(raw);
    if (!isRecord(stored)) return 'failed';
    const keys = stored.keymapOverrides ?? {};
    if (!isRecord(keys)) return 'failed';
    if (version(keys) !== stamp) return 'stale';
    const next = sanitizeKeymapOverrides(requested, isMac);
    const effective = effectiveKeymap(next, isMac);
    const merged = { ...keys };
    for (const { id } of KEYMAP_ACTIONS) {
      // A malformed or conflicting override must not silently save defaults.
      if (requested[id] && JSON.stringify(requested[id]) !== JSON.stringify(effective.bindings[id])) {
        return 'failed';
      }
      if (JSON.stringify(before[id]) === JSON.stringify(next[id])) continue;
      if (next[id]) merged[id] = next[id];
      else delete merged[id];
    }
    if (version(merged) !== JSON.stringify(next)) return 'stale';
    const body = JSON.stringify({ ...stored, keymapOverrides: merged });
    if (storage.getItem(PREFS_STORAGE_KEY) !== raw) return 'stale';
    storage.setItem(PREFS_STORAGE_KEY, body);
    return next;
  } catch {
    return 'failed';
  }
}

/** Background opens wait for a native owner check. Keep every current tab
 * and its recency, and merge only the strip into the latest settings. */
export function saveBackgroundTabs(
  before: UiPreferences, tabs: OpenTab[], storage: PreferenceStorage | null = defaultStorage(),
): boolean {
  return tabs.length === before.openTabs.length + 1 && saveTabInsertions(before, tabs, storage);
}

/** An archive undo may return multiple verified primary views. Keep every
 * existing tab in order and never evict a newer view to make room. */
export function saveArchiveTabs(
  before: UiPreferences, tabs: OpenTab[], storage: PreferenceStorage | null = defaultStorage(),
): boolean {
  if (tabs.length <= before.openTabs.length || tabs.length > HARD_MAX_OPEN_TABS) return false;
  const previous = new Set(before.openTabs.map((tab) => tab.id));
  const kept = tabs.filter((tab) => previous.has(tab.id));
  if (before.openTabs.some((tab, i) => kept[i]?.id !== tab.id)) return false;
  return saveTabInsertions(before, tabs, storage);
}

function saveTabInsertions(
  before: UiPreferences, tabs: OpenTab[], storage: PreferenceStorage | null,
): boolean {
  if (!storage || tabs.length > HARD_MAX_OPEN_TABS) return false;
  const same = (a: OpenTab, b?: OpenTab) =>
    a.id === b?.id && a.sessionId === b.sessionId && a.lastUsedAt === b.lastUsedAt;
  const openTabs = normalizeOpenTabs(tabs);
  if (openTabs.length !== tabs.length ||
      before.openTabs.some((old) => !openTabs.some((tab) => same(old, tab))) ||
      before.snoozedTabs.some((saved) => openTabs.some((tab) => saved.id === tab.id))) return false;
  try {
    const raw = storage.getItem(PREFS_STORAGE_KEY);
    const record: unknown = raw === null ? {} : JSON.parse(raw);
    if (!isRecord(record)) return false;
    const current = parsePreferences(record);
    if ((record.openTabs !== undefined &&
          (!Array.isArray(record.openTabs) || record.openTabs.length !== current.openTabs.length)) ||
        current.interfaceLayout !== before.interfaceLayout || current.activeTabId !== before.activeTabId ||
        current.snoozeTabs !== before.snoozeTabs ||
        JSON.stringify(current.snoozedTabs) !== JSON.stringify(before.snoozedTabs) ||
        current.openTabs.length !== before.openTabs.length ||
        current.openTabs.some((tab, i) => !same(tab, before.openTabs[i])) ||
        storage.getItem(PREFS_STORAGE_KEY) !== raw) return false;
    storage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ ...record, openTabs }));
    return true;
  } catch {
    return false;
  }
}

const preferenceKeys = Object.keys(DEFAULT_PREFERENCES) as (keyof UiPreferences)[];

// Compare normalized values. The order of tabs and presets matters, but
// their property order can differ between a user action and a fresh parse.
function sameValue(a: unknown, b: unknown): boolean {
  if (a === b) return true;
  if (Array.isArray(a) && Array.isArray(b)) {
    return a.length === b.length && a.every((entry, index) => sameValue(entry, b[index]));
  }
  if (!isRecord(a) || !isRecord(b)) return false;
  const keys = Object.keys(a);
  return keys.length === Object.keys(b).length && keys.every(key => Object.hasOwn(b, key) && sameValue(a[key], b[key]));
}

/** Consult only the current record. A clear or a broken store must never
 * restore an old grant by running the startup migration a second time. */
export function currentPreferences(storage: PreferenceStorage | null = defaultStorage()): UiPreferences | null {
  try {
    const raw = storage?.getItem(PREFS_STORAGE_KEY);
    if (raw === undefined) return null;
    if (raw === null) return defaultPreferences();
    const record: unknown = JSON.parse(raw);
    return isRecord(record) ? parsePreferences(record) : null;
  } catch {
    return null;
  }
}

/** Recheck only an existing global grant before replying. The storage event
 * may still be queued behind the permission request. */
export function storedAutoAccept(raw?: string | null): boolean {
  try {
    const value = raw === undefined ? defaultStorage()?.getItem(PREFS_STORAGE_KEY) : raw;
    const record: unknown = value ? JSON.parse(value) : null;
    return isRecord(record) && record.autoAcceptPermissions === true;
  } catch {
    return false;
  }
}

/** Compare only the fields the user changed and keep the rest of the latest
 * record verbatim. The caller keeps its own tab/session state and never adopts
 * another window's permission grant. */
export function savePreferenceEdit(
  expected: UiPreferences,
  prefs: UiPreferences,
  storage: PreferenceStorage | null = defaultStorage(),
  selected?: Partial<UiPreferences>,
): UiPreferences | 'stale' | 'failed' {
  if (!storage) return 'failed';
  try {
    const raw = storage.getItem(PREFS_STORAGE_KEY);
    const record: unknown = raw === null ? {} : JSON.parse(raw);
    if (!isRecord(record)) return 'failed';
    const current = parsePreferences(record);
    const changes = preferenceKeys.filter(key => !sameValue(expected[key], prefs[key]));
    // A multi-field preset can include values unchanged in this window.
    // Acknowledging those when the store differs would confirm a partial edit.
    if (selected && preferenceKeys.some(key => Object.hasOwn(selected, key) && !changes.includes(key) &&
        !sameValue(current[key], expected[key]))) return 'stale';
    const narrowing = changes.length === 1 && changes[0] === 'autoAcceptPermissions' && !prefs.autoAcceptPermissions;
    const tabs = changes.some(key => key === 'openTabs' || key === 'activeTabId' || key === 'snoozedTabs');
    const now = Date.now();
    if (!narrowing && (expected.snoozeTabs || prefs.snoozeTabs || (tabs && current.snoozeTabs))) {
      // A different window can consume a return and close it again without
      // changing the open tab IDs. Do not recreate that receipt.
      if (current.snoozeTabs !== expected.snoozeTabs ||
          !sameValue(current.snoozedTabs, parseSnoozes(expected.snoozedTabs, expected.openTabs, now))) return 'stale';
    }
    if (tabs && (!sameValue(current.openTabs, normalizeOpenTabs(expected.openTabs)) ||
        current.activeTabId !== normalizeActiveTabId(expected.openTabs, expected.activeTabId))) return 'stale';

    const merged = { ...record };
    // An old record has one explicit choice for both kinds. Freeze that
    // inherited prose choice before changing the source field independently.
    if (changes.includes('wrapFileLines') && !Object.hasOwn(merged, 'wrapProseLines')) {
      merged.wrapProseLines = current.wrapProseLines;
    }
    for (const key of changes) {
      // Shortcut moves have their own per-action validation and atomic write.
      if (key === 'keymapOverrides') return 'failed';
      if (key === 'soundByEvent') {
        const choices = isRecord(record.soundByEvent) ? { ...record.soundByEvent } : {};
        for (const kind of SOUND_EVENT_KINDS) {
          const old = expected.soundByEvent[kind];
          const next = prefs.soundByEvent[kind];
          if (old === next) continue;
          if (current.soundByEvent[kind] !== old && current.soundByEvent[kind] !== next) return 'stale';
          choices[kind] = next;
        }
        merged.soundByEvent = choices;
      } else if (key === 'snoozedTabs') {
        // Project only the approved receipt fields below.
        continue;
      } else if (key === 'openTabs' || key === 'activeTabId') {
        merged[key] = prefs[key];
      } else {
        if (!sameValue(current[key], expected[key]) && !sameValue(current[key], prefs[key])) return 'stale';
        merged[key] = prefs[key];
      }
    }
    let applied = prefs;
    // A different window can change the other half of the old shared
    // setting. Acknowledge the saved pair without adopting unrelated edits.
    if (changes.includes('wrapFileLines') && !changes.includes('wrapProseLines')) {
      applied = { ...applied, wrapProseLines: current.wrapProseLines };
    } else if (changes.includes('wrapProseLines') && !changes.includes('wrapFileLines')) {
      applied = { ...applied, wrapFileLines: current.wrapFileLines };
    }
    if (changes.includes('snoozedTabs') || (tabs && prefs.snoozeTabs) || prefs.snoozeTabs !== expected.snoozeTabs) {
      const snoozedTabs = prefs.snoozeTabs ? parseSnoozes(prefs.snoozedTabs, prefs.openTabs, now) : [];
      merged.snoozedTabs = snoozedTabs;
      if (!sameValue(snoozedTabs, prefs.snoozedTabs)) applied = { ...applied, snoozedTabs };
    }
    const body = JSON.stringify(merged);
    if (storage.getItem(PREFS_STORAGE_KEY) !== raw) return 'stale';
    if (changes.length && body !== raw) storage.setItem(PREFS_STORAGE_KEY, body);
    return applied.autoAcceptPermissions && merged.autoAcceptPermissions !== true
      ? { ...applied, autoAcceptPermissions: false } : applied;
  } catch {
    return 'failed';
  }
}

/** Sibling windows share the model list and numbered shortcuts. Keep
 * the previous arrays when unchanged so an unrelated write does not retire
 * an in-progress provider review or a picker selection. */
export function refreshModelPreferences(
  previous: UiPreferences, latest = currentPreferences(),
): UiPreferences {
  if (!latest) return previous;
  let next = previous;
  for (const key of ['hiddenModels', 'favouriteModels', 'modelPresets'] as const) {
    if (!sameValue(previous[key], latest[key])) next = { ...next, [key]: latest[key] };
  }
  return next;
}

/** Offer the current values for a deliberate retry after a conflict. Leave
 * navigation, shortcuts and tab receipts under their own ownership checks. */
export function refreshPreferenceEdit(
  previous: UiPreferences, patch: Partial<UiPreferences>, latest = currentPreferences(),
): UiPreferences {
  const refreshed = { ...previous, autoAcceptPermissions: previous.autoAcceptPermissions && !!latest?.autoAcceptPermissions };
  if (latest) {
    for (const key of preferenceKeys) {
      if (!Object.hasOwn(patch, key) || key === 'openTabs' || key === 'activeTabId' || key === 'snoozedTabs' ||
          key === 'snoozeTabs' || key === 'keymapOverrides' || key === 'autoAcceptPermissions') continue;
      Object.assign(refreshed, { [key]: latest[key] });
    }
  }
  return refreshed;
}

/** Full snapshots are used for initialization. Editing a running window
 * must provide the original view to avoid replacing someone else's changes. */
export function savePreferences(
  prefs: UiPreferences,
  storage: PreferenceStorage | null = defaultStorage(),
  expected?: UiPreferences,
): boolean {
  if (expected) return typeof savePreferenceEdit(expected, prefs, storage) !== 'string';
  if (!storage) return false;
  try {
    const snoozedTabs = prefs.snoozeTabs ? parseSnoozes(prefs.snoozedTabs, prefs.openTabs, Date.now()) : [];
    storage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ ...prefs, snoozedTabs }));
    return true;
  } catch {
    return false;
  }
}

export interface DocumentPreferenceInput
  extends Pick<UiPreferences, 'zoom' | 'reduceMotion' | 'colorScheme'> {
  uiFont?: UiFontId;
  codeFont?: CodeFontId;
  textRendering?: TextRendering;
  themePreset?: ThemePresetId;
}

/** Window event fired when the resolved scheme or theme preset changes (T40). */
export { APPEARANCE_CHANGE_EVENT } from './themePreview';

/**
 * Apply document-level preferences: `--ui-zoom` (consumed by the app-frame CSS),
 * `data-reduce-motion` (System/On/Off), `data-color-scheme`
 * (dark/light/system), `--font-sans` + `--font-mono` stacks, `data-zoom`, and
 * (T40) `data-theme-preset` + `data-resolved-scheme` for the curated palette
 * and light/dark Shiki + xterm themes.
 * Safe to call repeatedly and in non-browser tests.
 */
export function applyPreferencesToDocument(
  prefs: DocumentPreferenceInput,
  root: HTMLElement | null = typeof document === 'undefined' ? null : document.documentElement,
): void {
  if (root === null) return;
  const scale = prefs.zoom / 100;
  root.style.setProperty('--ui-zoom', String(scale));
  root.style.setProperty('--font-sans', uiFontStack(prefs.uiFont ?? 'system'));
  root.style.setProperty('--font-mono', codeFontStack(prefs.codeFont ?? 'system'));
  root.dataset.zoom = String(prefs.zoom);
  root.dataset.reduceMotion = prefs.reduceMotion;
  root.dataset.textRendering = resolveTextRendering(prefs.textRendering).current.id;
  root.dataset.colorScheme = prefs.colorScheme;
  const themePreset = normalizeThemePreset(prefs.themePreset);
  // Resolve System against the OS preference so the CSS only needs one
  // `html[data-resolved-scheme='light']` branch; App re-applies this on
  // matchMedia change so a live OS switch repaints immediately.
  let prefersLight = false;
  try {
    prefersLight =
      typeof window !== 'undefined' &&
      typeof window.matchMedia === 'function' &&
      window.matchMedia('(prefers-color-scheme: light)').matches;
  } catch {
    prefersLight = false;
  }
  const resolved = resolveScheme(prefs.colorScheme, prefersLight);
  applyDocumentTheme(root, resolved, themePreset);
}

/** True when `modelId` is hidden from the picker. */
export function isModelHidden(modelId: string, hidden: readonly string[]): boolean {
  return hidden.includes(modelId);
}

/** Models that should be offered in the composer model picker. */
export function filterVisibleModels<T extends Pick<ModelDto, 'id'>>(
  models: readonly T[],
  hidden: readonly string[],
): T[] {
  if (hidden.length === 0) return models.slice();
  const ids = new Set(hidden);
  return models.filter((model) => !ids.has(model.id));
}

/** Visible/total counts for the Models settings header. */
export function modelVisibilityCounts(
  models: readonly Pick<ModelDto, 'id'>[],
  hidden: readonly string[] | ReadonlySet<string>,
): { visible: number; hidden: number; total: number } {
  const ids = 'has' in hidden ? hidden : new Set(hidden);
  const hiddenKnown = models.reduce(
    (count, model) => count + (ids.has(model.id) ? 1 : 0),
    0,
  );
  return { visible: models.length - hiddenKnown, hidden: hiddenKnown, total: models.length };
}

/** Toggle one model's visibility; returns a new array, keeping unknown ids intact. */
export function toggleHiddenModel(hidden: readonly string[], modelId: string): string[] {
  return hidden.includes(modelId)
    ? hidden.filter((id) => id !== modelId)
    : [...hidden, modelId];
}

/**
 * Toggle one model's favourite star (T18); trims and ignores blank ids, keeps
 * unknown ids intact, and appends new stars so older favourites stay first.
 */
export function toggleFavouriteModel(
  favourites: readonly string[],
  modelId: string,
): string[] {
  const id = modelId.trim();
  if (id.length === 0) return favourites.slice();
  return favourites.includes(id)
    ? favourites.filter((entry) => entry !== id)
    : [...favourites, id];
}

/** Per-provider visibility summary for the Models page group header (T19). */
export interface ProviderVisibilitySummary {
  visible: number;
  hidden: number;
  total: number;
  /** True when every model of the provider is visible. */
  allVisible: boolean;
  /** True when no model of the provider is visible. */
  noneVisible: boolean;
}

/**
 * Visible/hidden/total counts for the exact group or subset being changed.
 */
export function providerVisibilitySummary(
  models: readonly Pick<ModelDto, 'id'>[],
  hidden: readonly string[] | ReadonlySet<string>,
): ProviderVisibilitySummary {
  const counts = modelVisibilityCounts(models, hidden);
  return {
    ...counts,
    allVisible: counts.total > 0 && counts.visible === counts.total,
    noneVisible: counts.total > 0 && counts.visible === 0,
  };
}

/**
 * Set visibility for the supplied IDs in one preference write. Preserve all
 * other IDs, including hidden nonmatches and temporarily unavailable routes.
 */
export function setProviderModelsVisible(
  hidden: readonly string[],
  modelIds: readonly string[],
  visible: boolean,
): string[] {
  const target = new Set<string>();
  for (const raw of modelIds) {
    const id = raw.trim();
    if (id.length > 0) target.add(id);
  }
  const kept: string[] = [];
  const seen = new Set<string>();
  for (const raw of hidden) {
    const id = raw.trim();
    if (id.length === 0 || seen.has(id) || target.has(id)) continue;
    seen.add(id);
    kept.push(id);
  }
  if (visible) return kept;
  for (const raw of modelIds) {
    const id = raw.trim();
    if (id.length === 0 || seen.has(id)) continue;
    seen.add(id);
    kept.push(id);
  }
  return kept;
}

/** Description shown for the reduce-motion preference in Appearance. */
export function reduceMotionDescription(pref: ReduceMotionPref): string {
  switch (pref) {
    case 'on':
      return 'No animations.';
    case 'off':
      return 'Animations always on.';
    default:
      return 'Follow system setting.';
  }
}
