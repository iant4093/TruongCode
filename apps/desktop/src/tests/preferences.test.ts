// UI preferences (T9): defaults, validation, localStorage persistence, zoom /
// reduce-motion / colour-scheme application, model visibility filtering and the
// toggle helpers used by Settings → Preferences / Appearance / Models.
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { ModelDto } from '../contract';
import { HARD_MAX_OPEN_TABS } from '../lib/tabs';
import {
  DEFAULT_PREFERENCES,
  FOLLOW_UP_BEHAVIOR_NOTE,
  FOLLOW_UP_BEHAVIOR_OPTIONS,
  INTERFACE_LAYOUT_NOTE,
  INTERFACE_LAYOUT_OPTIONS,
  LEGACY_PREFS_STORAGE_KEY,
  PREFS_STORAGE_KEY,
  interfaceLayoutHasSidebar,
  ZOOM_OPTIONS,
  applyPreferencesToDocument,
  defaultPreferences,
  filterVisibleModels,
  isModelHidden,
  loadPreferences,
  modelVisibilityCounts,
  parsePreferences,
  providerVisibilitySummary,
  questionSubmitKeyNote,
  questionSubmitKeyOptions,
  reduceMotionDescription,
  savePreferenceEdit,
  savePreferences,
  saveBackgroundTabs,
  toggleFavouriteModel,
  setProviderModelsVisible,
  toggleHiddenModel,
  type PreferenceStorage,
  type UiPreferences,
} from '../lib/preferences';
import { DEFAULT_SOUND_CHOICES } from '../lib/sounds';
import { resolveTextRendering, textRenderingOptions } from '../lib/textRendering';

function memoryStorage(initial: Record<string, string> = {}): PreferenceStorage & { data: Map<string, string> } {
  const data = new Map(Object.entries(initial));
  return {
    data,
    getItem: (key) => data.get(key) ?? null,
    setItem: (key, value) => {
      data.set(key, value);
    },
  };
}

function models(ids: string[]): ModelDto[] {
  return ids.map((id) => ({
    id,
    provider: 'meta',
    context_window: 128_000,
    max_output: 16_384,
    supports_thinking: false,
    supports_caching: false,
    reasoning_variants: [{ id: 'default', label: 'Default' }],
    input_cost_per_mtok: 0,
    output_cost_per_mtok: 0,
  }));
}

describe('UI preference defaults', () => {
  it('keeps reading positions opt-in and rejects a stale change without overwriting other display preferences', () => {
    for (const rememberTranscriptPosition of [undefined, false, 1, 'true', {}]) {
      expect(parsePreferences({ rememberTranscriptPosition }).rememberTranscriptPosition).toBe(false);
    }
    const storage = memoryStorage();
    const initial = loadPreferences(storage);
    const enabled = { ...initial, rememberTranscriptPosition: true };
    expect(savePreferenceEdit(initial, enabled, storage)).toMatchObject({ rememberTranscriptPosition: true });
    expect(loadPreferences(storage).rememberTranscriptPosition).toBe(true);
    expect(savePreferenceEdit(initial, { ...initial, wrapCodeBlocks: true }, storage)).not.toBe('stale');
    // An explicit reset from a window that still sees the old default is stale.
    expect(savePreferenceEdit(initial, initial, storage, { rememberTranscriptPosition: false })).toBe('stale');
    expect(savePreferenceEdit(initial, enabled, storage)).toMatchObject({ rememberTranscriptPosition: true });
    expect(loadPreferences(storage)).toMatchObject({ rememberTranscriptPosition: true, wrapCodeBlocks: true });
  });
  it('keeps Option as Meta unless a saved boolean explicitly opts into layout characters', () => {
    const storage = memoryStorage();
    const original = defaultPreferences();
    expect(original.terminalOptionMeta).toBe(true);
    for (const bad of [undefined, null, 'false', 'off', 0, {}, [false]]) {
      expect(parsePreferences({ terminalOptionMeta: bad }).terminalOptionMeta).toBe(true);
    }
    const layout = { ...original, terminalOptionMeta: false };
    expect(savePreferenceEdit(original, layout, storage)).toEqual(layout);
    expect(loadPreferences(storage).terminalOptionMeta).toBe(false);
    expect(savePreferenceEdit(layout, original, storage)).toEqual(original);
    expect(loadPreferences(storage).terminalOptionMeta).toBe(true);
  });

  it('keeps quoted insert until a saved boolean enables Windows terminal Ctrl+V paste', () => {
    const storage = memoryStorage();
    for (const bad of [undefined, null, 'true', 1, false, {}, ['true']]) {
      expect(parsePreferences({ terminalCtrlVPaste: bad }).terminalCtrlVPaste).toBe(false);
    }
    const original = defaultPreferences();
    expect(original.terminalCtrlVPaste).toBe(false);
    const paste = { ...original, terminalCtrlVPaste: true };
    expect(savePreferenceEdit(original, paste, storage)).toEqual(paste);
    expect(loadPreferences(storage).terminalCtrlVPaste).toBe(true);
    expect(savePreferenceEdit(paste, original, storage)).toEqual(original);
    expect(loadPreferences(storage).terminalCtrlVPaste).toBe(false);
  });

  it('only opts into the Windows system tray with a saved boolean', () => {
    const storage = memoryStorage();
    expect(defaultPreferences().closeToTray).toBe(false);
    for (const bad of [undefined, null, 'true', 1, false, {}]) {
      expect(parsePreferences({ closeToTray: bad }).closeToTray).toBe(false);
    }
    savePreferences(parsePreferences({ closeToTray: true }), storage);
    expect(loadPreferences(storage).closeToTray).toBe(true);
    savePreferences(parsePreferences({ closeToTray: false }), storage);
    expect(loadPreferences(storage).closeToTray).toBe(false);
  });

  it('opts into panel recall only for a saved true value', () => {
    for (const bad of [undefined, null, 'true', 1, false]) {
      expect(parsePreferences({ rememberChatPanels: bad }).rememberChatPanels).toBe(false);
    }
    const storage = memoryStorage();
    savePreferences(parsePreferences({ rememberChatPanels: true, sidebarVisible: false }), storage);
    expect(loadPreferences(storage)).toMatchObject({ rememberChatPanels: true, sidebarVisible: false });
  });

  it('keeps source line wrapping independent of wrapped transcript code', () => {
    const storage = memoryStorage();
    expect(parsePreferences({ wrapFileLines: 'yes', wrapCodeBlocks: true })).toMatchObject({
      wrapFileLines: false, wrapCodeBlocks: true,
    });
    savePreferences(parsePreferences({ wrapFileLines: true }), storage);
    expect(loadPreferences(storage)).toMatchObject({ wrapFileLines: true, wrapCodeBlocks: false });
  });

  it('migrates only a saved boolean file wrap choice to prose while keeping fresh prose wrapped', () => {
    expect(loadPreferences(memoryStorage())).toMatchObject({ wrapFileLines: false, wrapProseLines: true });
    for (const key of [PREFS_STORAGE_KEY, LEGACY_PREFS_STORAGE_KEY]) {
      for (const wrapFileLines of [true, false]) {
        const storage = memoryStorage({ [key]: JSON.stringify({ wrapFileLines }) });
        const initial = loadPreferences(storage);
        expect(initial).toMatchObject({ wrapFileLines, wrapProseLines: wrapFileLines });
        const next = { ...initial, wrapFileLines: !wrapFileLines };
        expect(savePreferenceEdit(initial, next, storage)).toMatchObject(next);
        expect(loadPreferences(storage)).toEqual(next);
      }
    }
    for (const bad of [null, 'true', 0, {}, []]) {
      expect(parsePreferences({ wrapFileLines: bad })).toMatchObject({ wrapFileLines: false, wrapProseLines: true });
      expect(parsePreferences({ wrapFileLines: false, wrapProseLines: bad }).wrapProseLines).toBe(true);
    }
  });

  it('merges a source wrap change with a concurrent prose edit without reviving the old shared value', () => {
    const storage = memoryStorage();
    const initial = loadPreferences(storage);
    expect(savePreferenceEdit(initial, { ...initial, wrapProseLines: false }, storage)).toMatchObject({
      wrapFileLines: false, wrapProseLines: false,
    });
    expect(savePreferenceEdit(initial, { ...initial, wrapFileLines: true }, storage)).toMatchObject({
      wrapFileLines: true, wrapProseLines: false, wrapCodeBlocks: false,
    });
    expect(savePreferenceEdit(initial, initial, storage, { wrapProseLines: true })).toBe('stale');
    expect(loadPreferences(storage)).toMatchObject({ wrapFileLines: true, wrapProseLines: false });
  });

  it('only enables web sources when explicitly saved and round-trips the choice', () => {
    const storage = memoryStorage();
    for (const bad of [undefined, null, 'true', 1, false, {}]) {
      expect(parsePreferences({ showSources: bad }).showSources).toBe(false);
    }
    savePreferences(parsePreferences({ showSources: true, wrapCodeBlocks: true }), storage);
    expect(loadPreferences(storage)).toMatchObject({ showSources: true, wrapCodeBlocks: true });
    savePreferences({ ...loadPreferences(storage), showSources: false }, storage);
    expect(loadPreferences(storage).showSources).toBe(false);
  });

  it('folds long prompts by default and preserves saved opt-outs across preference versions', () => {
    expect(loadPreferences(memoryStorage()).foldUserMessages).toBe(true);
    for (const key of [LEGACY_PREFS_STORAGE_KEY, PREFS_STORAGE_KEY]) {
      const older = memoryStorage({ [key]: JSON.stringify({ zoom: 110 }) });
      expect(loadPreferences(older)).toMatchObject({ zoom: 110, foldUserMessages: true });
      for (const foldUserMessages of [true, false]) {
        const saved = memoryStorage({ [key]: JSON.stringify({ foldUserMessages, zoom: 110 }) });
        expect(loadPreferences(saved)).toMatchObject({ foldUserMessages, zoom: 110 });
        savePreferences({ ...loadPreferences(saved), zoom: 100 }, saved);
        expect(loadPreferences(saved)).toMatchObject({ foldUserMessages, zoom: 100 });
      }
    }
  });

  it('restores each timeline preference independently and preserves unrelated saved controls', () => {
    const storage = memoryStorage();
    const settings = {
      timelineWidth: 'wide', wrapCodeBlocks: true, foldUserMessages: true, scrollToBottomOnSubmit: false,
      findPreviews: true,
      zoom: 110, spellcheck: false,
    };
    savePreferences(parsePreferences(settings), storage);
    expect(loadPreferences(storage)).toMatchObject(settings);
    expect(parsePreferences({ ...settings, timelineWidth: 'full', foldUserMessages: 'yes',
      wrapCodeBlocks: 1, scrollToBottomOnSubmit: 0, findPreviews: 'yes' })).toMatchObject({
      timelineWidth: 'comfortable', foldUserMessages: true, wrapCodeBlocks: false, scrollToBottomOnSubmit: true,
      findPreviews: false,
      zoom: 110, spellcheck: false,
    });
    expect(parsePreferences({ timelineWidth: 'focused' }).timelineWidth).toBe('focused');
  });

  it('keeps larger transcript text opt-in and independent from wrapping, width and interface settings', () => {
    for (const value of [undefined, null, 1, 'true', [], {}]) {
      expect(parsePreferences({ highReadability: value }).highReadability).toBe(false);
    }
    for (const key of [LEGACY_PREFS_STORAGE_KEY, PREFS_STORAGE_KEY]) {
      const storage = memoryStorage({ [key]: JSON.stringify({
        timelineWidth: 'wide', zoom: 110, wrapCodeBlocks: true, textRendering: 'precision',
      }) });
      const initial = loadPreferences(storage);
      expect(initial.highReadability).toBe(false);
      for (const highReadability of [true, false]) {
        savePreferences({ ...loadPreferences(storage), highReadability }, storage);
        expect(loadPreferences(storage)).toEqual({ ...initial, highReadability });
      }
    }
  });

  it('enables empty Enter queue review only on an explicit boolean opt-in', () => {
    for (const value of [false, undefined, null, 1, 'true', {}, []]) {
      expect(parsePreferences({ reviewQueuedOnEnter: value }).reviewQueuedOnEnter).toBe(false);
    }
    expect(parsePreferences({ reviewQueuedOnEnter: true }).reviewQueuedOnEnter).toBe(true);
  });

  it('matches the defaults: spellcheck on, auto-accept fallback off, dark, 100%, system motion, all models visible (no Show agent field since T60)', () => {
    expect(DEFAULT_PREFERENCES).toEqual({
      spellcheck: true,
      autoAcceptPermissions: false,
      followUpBehavior: 'steer',
      reviewQueuedOnEnter: false,
      questionSubmitKey: 'enter',
      timelineShell: 'grouped', timelineEdits: 'grouped', timelineReasoning: 'grouped',
      timelineWorkers: 'grouped', timelineNotices: 'separate', timelineTools: 'grouped',
      timelineCommentary: 'separate',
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
      themePreset: 'default',
      zoom: 100,
      pinchZoom: true,
      reduceMotion: 'system',
      screenReader: 'auto',
      textRendering: 'default',
  uiFont: 'system',
  codeFont: 'system',
  terminalShell: 'default',
  terminalPwshMarks: false,
  terminalPowerShellMarks: false,
  terminalCmdMarks: false,
  terminalGitBashMarks: false,
  terminalWslMarks: false,
  terminalFontSize: 13,
  terminalFontFamily: 'system',
  terminalLineHeight: 1.2,
  terminalCursorStyle: 'bar',
  terminalCursorBlink: true,
  terminalCtrlVPaste: false,
  terminalOptionMeta: true,
  terminalPalette: 'auto',
  notifyAgent: true,
      notifyPermissions: true,
      notifyQuestions: true,
      notifyErrors: false,
      soundByEvent: { agent: 'pack', permissions: 'pack', questions: 'pack', errors: 'pack' },
      soundInterface: false,
      soundPack: 'default',
      soundVolume: 100,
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
    });
    expect(ZOOM_OPTIONS.map(([value]) => value)).toEqual([90, 100, 110, 120]);
  });
});

describe('preference validation', () => {
  it('cycles only through supported rendering choices and retains a saved preference across devices', () => {
    const supportsAll = () => true;
    const mac = textRenderingOptions(true, supportsAll);
    const win = textRenderingOptions(false, supportsAll);
    expect(resolveTextRendering('precision', mac).next?.id).toBe('system');
    expect(resolveTextRendering('system', mac).next?.id).toBe('default');
    expect(resolveTextRendering('precision', win).next?.id).toBe('default');
    expect(resolveTextRendering('system', win).current.id).toBe('default');
    const basic = textRenderingOptions(false, (_property, value) => value === 'geometricPrecision');
    expect(resolveTextRendering('default', basic).next?.id).toBe('precision');
    expect(resolveTextRendering('legibility', textRenderingOptions(false, () => false)).next).toBeNull();
    for (const bad of [null, 3, {}, 'windfoil', 'url(unsafe)']) {
      expect(parsePreferences({ textRendering: bad }).textRendering).toBe('default');
    }
    const prefs = parsePreferences({ textRendering: 'system', codeFont: 'menlo', colorScheme: 'light' });
    const storage = memoryStorage();
    savePreferences(prefs, storage);
    expect(loadPreferences(storage)).toEqual(prefs);
    const root = { style: { setProperty: vi.fn() }, dataset: {} as Record<string, string> };
    applyPreferencesToDocument(prefs, root as unknown as HTMLElement);
    expect(root.dataset.textRendering).toBe('default');
    expect(root.dataset.colorScheme).toBe('light');
    expect(loadPreferences(storage).textRendering).toBe('system');
  });

  it('falls back per field for missing/corrupt values and ignores unknown keys', () => {
    expect(parsePreferences(null)).toEqual(DEFAULT_PREFERENCES);
    expect(parsePreferences('nope')).toEqual(DEFAULT_PREFERENCES);
    expect(parsePreferences([])).toEqual(DEFAULT_PREFERENCES);
    const parsed = parsePreferences({
      showAgent: 'yes',
      spellcheck: false,
      autoAcceptPermissions: true,
      colorScheme: 'blue',
      zoom: 137,
      reduceMotion: 'sometimes',
      hiddenModels: ['a', ' a ', '', 42, 'b', 'b', null],
      favouriteModels: [' gpt-4.1 ', 'gpt-4.1', 7, '', 'big-pickle'],
      unknown: true,
    });
    expect(parsed).toEqual({
      ...DEFAULT_PREFERENCES,
      spellcheck: false,
      autoAcceptPermissions: true,
      colorScheme: 'dark',
      zoom: 100,
      reduceMotion: 'system',
      hiddenModels: ['a', 'b'],
      favouriteModels: ['gpt-4.1', 'big-pickle'],
    });
  });

  it('accepts the supported enum/zoom values', () => {
    const parsed = parsePreferences({
      spellcheck: false,
      autoAcceptPermissions: true,
      colorScheme: 'system',
      zoom: 120,
      reduceMotion: 'on',
      hiddenModels: ['gpt-6.3-astra'],
      favouriteModels: ['big-pickle'],
    });
    expect(parsed).toEqual<UiPreferences>({
      ...DEFAULT_PREFERENCES,
      spellcheck: false,
      autoAcceptPermissions: true,
      colorScheme: 'system',
      zoom: 120,
      reduceMotion: 'on',
      hiddenModels: ['gpt-6.3-astra'],
      favouriteModels: ['big-pickle'],
    });
    expect(parsePreferences({ zoom: 90, reduceMotion: 'off' })).toMatchObject({ zoom: 90, reduceMotion: 'off' });
    // Light is a real scheme now (T10); invalid schemes still fall back to dark.
    expect(parsePreferences({ colorScheme: 'light' }).colorScheme).toBe('light');
    expect(parsePreferences({ colorScheme: 'neon' }).colorScheme).toBe('dark');
    expect(parsePreferences({ uiFont: 'serif', codeFont: 'courier' })).toMatchObject({ uiFont: 'serif', codeFont: 'courier' });
    expect(parsePreferences({ uiFont: 'comic-sans', codeFont: 'papyrus' })).toMatchObject({ uiFont: 'system', codeFont: 'system' });
    expect(parsePreferences({ notifyAgent: false, notifyErrors: true, soundInterface: true })).toMatchObject({ notifyAgent: false, notifyErrors: true, soundInterface: true });
    // T40: theme presets, sound pack + volume validate field by field.
    expect(parsePreferences({ themePreset: 'midnight', soundPack: 'crisp', soundVolume: 65 })).toMatchObject({
      themePreset: 'midnight',
      soundPack: 'crisp',
      soundVolume: 65,
    });
    expect(parsePreferences({ themePreset: 'neon', soundPack: 'loud', soundVolume: 'max' })).toMatchObject({
      themePreset: 'default',
      soundPack: 'default',
      soundVolume: 100,
    });
    expect(parsePreferences({ soundVolume: -20 }).soundVolume).toBe(0);
    expect(parsePreferences({ soundVolume: 700 }).soundVolume).toBe(100);
    expect(parsePreferences({ soundVolume: 41.6 }).soundVolume).toBe(42);
    expect(parsePreferences({ soundVolume: Number.NaN }).soundVolume).toBe(100);
    expect(parsePreferences({ soundVolume: Number.POSITIVE_INFINITY }).soundVolume).toBe(100);
  });

  it('T96 validates terminalShell and terminalFontSize: curated ids, 11–20 clamp, corrupt fallback, round-trip', () => {
    // Defaults: Default ($SHELL) shell + 13 px (previous xterm size was 12.5).
    expect(DEFAULT_PREFERENCES.terminalShell).toBe('default');
    expect(DEFAULT_PREFERENCES.terminalFontSize).toBe(13);
    expect(parsePreferences({}).terminalShell).toBe('default');
    expect(parsePreferences({}).terminalFontSize).toBe(13);
    // Every curated id round-trips (Unix + Windows names stored cross-platform;
    // the host/list fallback decides whether it is usable on this machine).
    for (const shell of ['default', 'zsh', 'bash', 'sh', 'pwsh', 'powershell', 'cmd', 'gitbash', 'wsl'] as const) {
      expect(parsePreferences({ terminalShell: shell }).terminalShell).toBe(shell);
    }
    // Unknown / non-string shells fall back to Default, never arbitrary input.
    for (const bad of ['fish', 'sh -c evil', '/bin/bash', 'ZSH', '', ' zsh', 42, null, {}]) {
      expect(parsePreferences({ terminalShell: bad }).terminalShell).toBe('default');
    }
    // Font size accepts every integer in 11–20 and clamps out-of-range numbers.
    for (let size = 11; size <= 20; size += 1) {
      expect(parsePreferences({ terminalFontSize: size }).terminalFontSize).toBe(size);
    }
    expect(parsePreferences({ terminalFontSize: 5 }).terminalFontSize).toBe(11);
    expect(parsePreferences({ terminalFontSize: 0 }).terminalFontSize).toBe(11);
    expect(parsePreferences({ terminalFontSize: -40 }).terminalFontSize).toBe(11);
    expect(parsePreferences({ terminalFontSize: 99 }).terminalFontSize).toBe(20);
    expect(parsePreferences({ terminalFontSize: 14.6 }).terminalFontSize).toBe(15);
    expect(parsePreferences({ terminalFontSize: 10.4 }).terminalFontSize).toBe(11);
    // Non-numeric / non-finite values fall back to the default.
    for (const bad of ['16', null, undefined, true, {}, Number.NaN, Number.POSITIVE_INFINITY]) {
      expect(parsePreferences({ terminalFontSize: bad }).terminalFontSize).toBe(13);
    }
    // Persisted round-trip through localStorage keeps both fields.
    const storage = memoryStorage();
    const chosen: UiPreferences = {
      ...DEFAULT_PREFERENCES,
      terminalShell: 'bash',
      terminalFontSize: 18,
    };
    expect(savePreferences(chosen, storage)).toBe(true);
    expect(loadPreferences(storage)).toEqual(chosen);
    // An old T94-era object without the fields loads the T96 defaults.
    storage.setItem(
      PREFS_STORAGE_KEY,
      JSON.stringify({ spellcheck: false, colorScheme: 'light', zoom: 110 }),
    );
    expect(loadPreferences(storage)).toMatchObject({
      spellcheck: false,
      colorScheme: 'light',
      zoom: 110,
      terminalShell: 'default',
      terminalFontSize: 13,
    });
  });

  it('T109 validates terminalFontFamily, terminalLineHeight, terminalCursorStyle and terminalCursorBlink: curated ids, clamp/quantize, corrupt fallback, round-trip', () => {
    // Defaults preserve the pre-T109 terminal rendering: system mono stack,
    // 1.2 line height, bar cursor, blinking cursor.
    expect(DEFAULT_PREFERENCES.terminalFontFamily).toBe('system');
    expect(DEFAULT_PREFERENCES.terminalLineHeight).toBe(1.2);
    expect(DEFAULT_PREFERENCES.terminalCursorStyle).toBe('bar');
    expect(DEFAULT_PREFERENCES.terminalCursorBlink).toBe(true);
    expect(parsePreferences({})).toMatchObject({
      terminalFontFamily: 'system',
      terminalLineHeight: 1.2,
      terminalCursorStyle: 'bar',
      terminalCursorBlink: true,
    });
    // Every curated font family id round-trips; arbitrary names/CSS do not.
    for (const family of ['system', 'sf-mono', 'menlo', 'monaco', 'jetbrains-mono', 'fira-code'] as const) {
      expect(parsePreferences({ terminalFontFamily: family }).terminalFontFamily).toBe(family);
    }
    for (const bad of ['Comic Sans', 'Menlo; background:red', 'url(evil)', "Menlo'}", '', 'MENLO', 42, null, {}, []]) {
      expect(parsePreferences({ terminalFontFamily: bad }).terminalFontFamily).toBe('system');
    }
    // Line height: finite numbers clamp to 1.0–1.6 and quantize to 0.1; all
    // seven selectable values round-trip; non-numbers/non-finite → 1.2.
    for (const height of [1.0, 1.1, 1.2, 1.3, 1.4, 1.5, 1.6]) {
      expect(parsePreferences({ terminalLineHeight: height }).terminalLineHeight).toBe(height);
    }
    expect(parsePreferences({ terminalLineHeight: 0.1 }).terminalLineHeight).toBe(1.0);
    expect(parsePreferences({ terminalLineHeight: -4 }).terminalLineHeight).toBe(1.0);
    expect(parsePreferences({ terminalLineHeight: 9 }).terminalLineHeight).toBe(1.6);
    expect(parsePreferences({ terminalLineHeight: 1.26 }).terminalLineHeight).toBe(1.3);
    expect(parsePreferences({ terminalLineHeight: 1.049 }).terminalLineHeight).toBe(1.0);
    expect(parsePreferences({ terminalLineHeight: 99.9 }).terminalLineHeight).toBe(1.6);
    for (const bad of ['1.4', null, undefined, true, {}, [], Number.NaN, Number.POSITIVE_INFINITY, Number.NEGATIVE_INFINITY]) {
      expect(parsePreferences({ terminalLineHeight: bad }).terminalLineHeight).toBe(1.2);
    }
    // Cursor style: only block/bar/underline; everything else → bar.
    for (const style of ['block', 'bar', 'underline'] as const) {
      expect(parsePreferences({ terminalCursorStyle: style }).terminalCursorStyle).toBe(style);
    }
    for (const bad of ['beam', 'BLOCK', '', 'block; x', 1, null, {}, []]) {
      expect(parsePreferences({ terminalCursorStyle: bad }).terminalCursorStyle).toBe('bar');
    }
    // Blink: strict booleans only; truthy/falsy non-booleans → true default.
    expect(parsePreferences({ terminalCursorBlink: false }).terminalCursorBlink).toBe(false);
    expect(parsePreferences({ terminalCursorBlink: true }).terminalCursorBlink).toBe(true);
    for (const bad of ['false', 'true', 0, 1, null, undefined, {}, []]) {
      expect(parsePreferences({ terminalCursorBlink: bad }).terminalCursorBlink).toBe(true);
    }
    // Persisted round-trip through localStorage keeps all four T109 fields plus
    // the untouched T96 shell/font-size preferences.
    const storage = memoryStorage();
    const chosen: UiPreferences = {
      ...DEFAULT_PREFERENCES,
      terminalShell: 'zsh',
      terminalFontSize: 17,
      terminalFontFamily: 'jetbrains-mono',
      terminalLineHeight: 1.5,
      terminalCursorStyle: 'block',
      terminalCursorBlink: false,
    };
    expect(savePreferences(chosen, storage)).toBe(true);
    expect(loadPreferences(storage)).toEqual(chosen);
    // A stored object with explicit T109 fields loads them verbatim.
    // A pre-T109 (T96/T103-era) stored object without the four fields loads
    // the rendering-preserving defaults; the T96 fields still round-trip.
    storage.setItem(
      PREFS_STORAGE_KEY,
      JSON.stringify({
        spellcheck: false,
        terminalShell: 'bash',
        terminalFontSize: 16,
        terminalFontFamily: 'menlo',
        terminalLineHeight: 1.4,
        terminalCursorStyle: 'underline',
        terminalCursorBlink: false,
      }),
    );
    expect(loadPreferences(storage)).toMatchObject({
      spellcheck: false,
      terminalShell: 'bash',
      terminalFontSize: 16,
      terminalFontFamily: 'menlo',
      terminalLineHeight: 1.4,
      terminalCursorStyle: 'underline',
      terminalCursorBlink: false,
    });
    storage.setItem(
      PREFS_STORAGE_KEY,
      JSON.stringify({ spellcheck: false, terminalShell: 'sh', terminalFontSize: 15 }),
    );
    expect(loadPreferences(storage)).toMatchObject({
      spellcheck: false,
      terminalShell: 'sh',
      terminalFontSize: 15,
      terminalFontFamily: 'system',
      terminalLineHeight: 1.2,
      terminalCursorStyle: 'bar',
      terminalCursorBlink: true,
    });
  });

  it('T114 validates terminalPalette: curated ids round-trip, corrupt falls back to auto, pre-T114 prefs load auto', () => {
    // Default = follow the app scheme (pre-T114 terminal rendering).
    expect(DEFAULT_PREFERENCES.terminalPalette).toBe('auto');
    expect(parsePreferences({}).terminalPalette).toBe('auto');
    expect(defaultPreferences().terminalPalette).toBe('auto');
    for (const palette of ['auto', 'dark', 'light', 'high-contrast'] as const) {
      expect(parsePreferences({ terminalPalette: palette }).terminalPalette).toBe(palette);
    }
    for (const bad of [
      'neon',
      'AUTO',
      'Dark',
      'High Contrast',
      'high contrast',
      '',
      'auto; background:red',
      42,
      null,
      undefined,
      true,
      {},
      [],
    ]) {
      expect(parsePreferences({ terminalPalette: bad }).terminalPalette).toBe('auto');
    }
    // A palette choice persists through localStorage alongside the T96/T109
    // fields; the rest of the blob round-trips unchanged.
    const storage = memoryStorage();
    const chosen: UiPreferences = {
      ...DEFAULT_PREFERENCES,
      terminalShell: 'zsh',
      terminalFontSize: 16,
      terminalFontFamily: 'menlo',
      terminalLineHeight: 1.4,
      terminalCursorStyle: 'underline',
      terminalCursorBlink: false,
      terminalPalette: 'high-contrast',
    };
    expect(savePreferences(chosen, storage)).toBe(true);
    expect(loadPreferences(storage)).toEqual(chosen);
    expect(loadPreferences(storage).terminalPalette).toBe('high-contrast');
    // Explicit Dark/Light round-trip too.
    for (const palette of ['dark', 'light'] as const) {
      storage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ terminalPalette: palette }));
      expect(loadPreferences(storage).terminalPalette).toBe(palette);
    }
    // A pre-T114 stored object (no terminalPalette field) loads `auto` while
    // every existing field keeps its stored value.
    storage.setItem(
      PREFS_STORAGE_KEY,
      JSON.stringify({
        spellcheck: false,
        colorScheme: 'light',
        terminalShell: 'sh',
        terminalFontSize: 15,
        terminalFontFamily: 'fira-code',
        terminalCursorStyle: 'block',
      }),
    );
    expect(loadPreferences(storage)).toMatchObject({
      spellcheck: false,
      colorScheme: 'light',
      terminalShell: 'sh',
      terminalFontSize: 15,
      terminalFontFamily: 'fira-code',
      terminalCursorStyle: 'block',
      terminalPalette: 'auto',
    });
    // A corrupt stored palette falls back to auto without touching other fields.
    storage.setItem(
      PREFS_STORAGE_KEY,
      JSON.stringify({ terminalPalette: '#ff0000', terminalFontSize: 17 }),
    );
    expect(loadPreferences(storage)).toMatchObject({
      terminalPalette: 'auto',
      terminalFontSize: 17,
    });
  });

  it('T55 validates followUpBehavior: Steer is the default, Queue round-trips, corrupt falls back to Steer', () => {
    expect(DEFAULT_PREFERENCES.followUpBehavior).toBe('steer');
    expect(parsePreferences({}).followUpBehavior).toBe('steer');
    expect(parsePreferences({ followUpBehavior: 'steer' }).followUpBehavior).toBe('steer');
    expect(parsePreferences({ followUpBehavior: 'queue' }).followUpBehavior).toBe('queue');
    // Backward compatible: a stored T23-era object without the field loads Steer.
    expect(parsePreferences({ spellcheck: false }).followUpBehavior).toBe('steer');
    // Corrupt/unknown values fall back to the OpenCode default (Steer).
    expect(parsePreferences({ followUpBehavior: 'inbox' }).followUpBehavior).toBe('steer');
    expect(parsePreferences({ followUpBehavior: 1 }).followUpBehavior).toBe('steer');
    expect(parsePreferences({ followUpBehavior: null }).followUpBehavior).toBe('steer');
    expect(FOLLOW_UP_BEHAVIOR_OPTIONS.map(([value]) => value)).toEqual(['steer', 'queue']);
    expect(FOLLOW_UP_BEHAVIOR_NOTE).toContain('Alt+Enter');
  });

  it('T69 validates questionSubmitKey: Enter is the default, ModEnter round-trips, corrupt falls back to Enter', () => {
    expect(DEFAULT_PREFERENCES.questionSubmitKey).toBe('enter');
    expect(parsePreferences({}).questionSubmitKey).toBe('enter');
    expect(parsePreferences({ questionSubmitKey: 'enter' }).questionSubmitKey).toBe('enter');
    expect(parsePreferences({ questionSubmitKey: 'modEnter' }).questionSubmitKey).toBe('modEnter');
    // Backward compatible: a stored T68-era object without the field loads Enter.
    expect(parsePreferences({ spellcheck: false }).questionSubmitKey).toBe('enter');
    // Corrupt/unknown values fall back to the OpenCode default (Enter).
    expect(parsePreferences({ questionSubmitKey: 'mod+enter' }).questionSubmitKey).toBe('enter');
    expect(parsePreferences({ questionSubmitKey: 'shiftEnter' }).questionSubmitKey).toBe('enter');
    expect(parsePreferences({ questionSubmitKey: 1 }).questionSubmitKey).toBe('enter');
    expect(parsePreferences({ questionSubmitKey: null }).questionSubmitKey).toBe('enter');
    // Platform labels + concise hint (OpenCode copy: the other Enter selects / newlines).
    expect(questionSubmitKeyOptions(true)).toEqual([
      ['enter', 'Enter'],
      ['modEnter', '⌘Enter'],
    ]);
    expect(questionSubmitKeyOptions(false)).toEqual([
      ['enter', 'Enter'],
      ['modEnter', 'Ctrl+Enter'],
    ]);
    expect(questionSubmitKeyNote('enter', true)).toBe(
      'Enter submits. Shift+Enter adds a newline.',
    );
    expect(questionSubmitKeyNote('modEnter', true)).toBe(
      '⌘Enter submits. Enter selects a choice or adds a newline.',
    );
    expect(questionSubmitKeyNote('modEnter', false)).toBe(
      'Ctrl+Enter submits. Enter selects a choice or adds a newline.',
    );
  });

  it('T69/T99: Questions notify defaults on, sound choice defaults to pack; legacy soundQuestions:false migrates to None', () => {
    expect(DEFAULT_PREFERENCES.notifyQuestions).toBe(true);
    expect(DEFAULT_PREFERENCES.soundByEvent.questions).toBe('pack');
    expect(parsePreferences({}).notifyQuestions).toBe(true);
    expect(parsePreferences({}).soundByEvent.questions).toBe('pack');
    expect(parsePreferences({ notifyQuestions: false, soundQuestions: false })).toMatchObject({
      notifyQuestions: false,
      soundByEvent: { questions: 'none' },
    });
    // Corrupt/non-boolean legacy values fall back to the default (pack = on), not to "off".
    expect(parsePreferences({ notifyQuestions: 'no', soundQuestions: 0 })).toMatchObject({
      notifyQuestions: true,
      soundByEvent: { questions: 'pack' },
    });
  });
});

describe('background tab persistence', () => {
  const active = { id: 'first', sessionId: 'one', lastUsedAt: 7 };
  const other = { id: 'new', sessionId: 'two', lastUsedAt: 8 };
  const before = parsePreferences({ openTabs: [active], activeTabId: active.id });

  it('merges a tab into the latest settings without copying extra data into persistence', () => {
    const raw = { ...before, autoAcceptPermissions: true, zoom: 120, extra: 'untouched' };
    const storage = memoryStorage({ [PREFS_STORAGE_KEY]: JSON.stringify(raw) });
    const added = { ...other, title: 'Private', workspace: '/secret' };
    expect(saveBackgroundTabs(before, [added, active], storage)).toBe(true);
    expect(JSON.parse(storage.getItem(PREFS_STORAGE_KEY)!)).toEqual({ ...raw, openTabs: [other, active] });
  });

  it('rejects stale strips, settings, replacement, malformed records and concurrent writes', () => {
    for (const patch of [{ openTabs: [] }, { openTabs: [{ ...active, lastUsedAt: 9 }] },
      { openTabs: [active, other] }, { openTabs: [active, null] }, { activeTabId: null },
      { interfaceLayout: 'top' }, { snoozeTabs: true }]) {
      const raw = JSON.stringify({ ...before, ...patch });
      const storage = memoryStorage({ [PREFS_STORAGE_KEY]: raw });
      expect(saveBackgroundTabs(before, [active, other], storage)).toBe(false);
      expect(storage.getItem(PREFS_STORAGE_KEY)).toBe(raw);
    }
    const storage = memoryStorage({ [PREFS_STORAGE_KEY]: JSON.stringify(before) });
    expect(saveBackgroundTabs(before, [other], storage)).toBe(false);
    expect(saveBackgroundTabs(before, [{ ...active, sessionId: 'changed' }, other], storage)).toBe(false);
    vi.spyOn(storage, 'getItem').mockReturnValueOnce(JSON.stringify(before)).mockReturnValueOnce(null);
    expect(saveBackgroundTabs(before, [active, other], storage)).toBe(false);
    expect(saveBackgroundTabs(before, [active, other], null)).toBe(false);
  });
});

describe('localStorage persistence', () => {
  it('ignores a legacy Show agent field from old stored preferences (T60 removed Show agent)', () => {
    expect('showAgent' in DEFAULT_PREFERENCES).toBe(false);
    expect(parsePreferences({ showAgent: false })).toEqual(DEFAULT_PREFERENCES);
    expect(
      loadPreferences(memoryStorage({ [PREFS_STORAGE_KEY]: '{"showAgent":false,"zoom":90}' })),
    ).toMatchObject({ zoom: 90, spellcheck: true, autoAcceptPermissions: false });
  });

  it('round-trips preferences under the typed key', () => {
    const storage = memoryStorage();
    const prefs: UiPreferences = {
      ...DEFAULT_PREFERENCES,
      zoom: 110,
      reduceMotion: 'on',
      colorScheme: 'system',
      themePreset: 'warm',
      soundPack: 'soft',
      soundVolume: 40,
      soundByEvent: { agent: 'soft', permissions: 'none', questions: 'pack', errors: 'default' },
      questionSubmitKey: 'modEnter',
      notifyQuestions: false,
      hiddenModels: ['claude-fable-5-2', 'gpt-4.1'],
      favouriteModels: ['big-pickle', 'openrouter/free'],
    };
    expect(savePreferences(prefs, storage)).toBe(true);
    expect(storage.data.has(PREFS_STORAGE_KEY)).toBe(true);
    expect(loadPreferences(storage)).toEqual(prefs);
    // T99: the new key is v2 (the legacy v1 key is only a migration source).
    expect(PREFS_STORAGE_KEY).toBe('truongcode.ui.preferences.v2');
    expect(PREFS_STORAGE_KEY).not.toBe(LEGACY_PREFS_STORAGE_KEY);
    expect(JSON.parse(storage.getItem(PREFS_STORAGE_KEY) ?? '{}')).toMatchObject({
      soundByEvent: prefs.soundByEvent,
    });
  });

  it('returns defaults for missing or corrupt JSON and never throws on storage failure', () => {
    expect(loadPreferences(memoryStorage())).toEqual(DEFAULT_PREFERENCES);
    expect(loadPreferences(memoryStorage({ [PREFS_STORAGE_KEY]: '{not json' }))).toEqual(DEFAULT_PREFERENCES);
    expect(loadPreferences(memoryStorage({ [PREFS_STORAGE_KEY]: '{"spellcheck":false,"zoom":90}' }))).toMatchObject(
      { zoom: 90, spellcheck: false, hiddenModels: [] },
    );
    const broken: PreferenceStorage = {
      getItem: () => {
        throw new Error('denied');
      },
      setItem: () => {
        throw new Error('quota');
      },
    };
    expect(loadPreferences(broken)).toEqual(DEFAULT_PREFERENCES);
    expect(savePreferences(DEFAULT_PREFERENCES, broken)).toBe(false);
  });
});

describe('per-event sound choices + v1 → v2 migration (T99)', () => {
  it('defaults every event to “Use sound pack” (pack) and never shares the default map', () => {
    expect(DEFAULT_PREFERENCES.soundByEvent).toEqual({
      agent: 'pack',
      permissions: 'pack',
      questions: 'pack',
      errors: 'pack',
    });
    expect(DEFAULT_PREFERENCES.soundInterface).toBe(false);
    // Fresh copies: mutating one caller's map cannot leak into defaults or others.
    const first = defaultPreferences();
    first.soundByEvent.agent = 'soft';
    expect(defaultPreferences().soundByEvent).toEqual(DEFAULT_SOUND_CHOICES);
    expect(DEFAULT_PREFERENCES.soundByEvent.agent).toBe('pack');
    expect(loadPreferences(memoryStorage()).soundByEvent).toEqual(DEFAULT_SOUND_CHOICES);
    expect(parsePreferences({ soundByEvent: { agent: 'crisp' } }).soundByEvent).toEqual({
      agent: 'crisp',
      permissions: 'pack',
      questions: 'pack',
      errors: 'pack',
    });
  });

  it('migrates legacy boolean toggles: false → none, true/missing → pack (Interface stays a toggle)', () => {
    const legacy = parsePreferences({
      soundAgent: false,
      soundPermissions: true,
      soundQuestions: false,
      soundErrors: false,
      soundInterface: true,
      spellcheck: false,
    });
    expect(legacy.soundByEvent).toEqual({
      agent: 'none',
      permissions: 'pack',
      questions: 'none',
      errors: 'none',
    });
    expect(legacy.soundInterface).toBe(true);
    expect(legacy.spellcheck).toBe(false);
    // Missing legacy toggles and corrupt non-boolean values → 'pack' (the default).
    expect(parsePreferences({}).soundByEvent).toEqual(DEFAULT_SOUND_CHOICES);
    expect(
      parsePreferences({ soundAgent: 'no', soundErrors: 0, soundQuestions: null }).soundByEvent,
    ).toEqual(DEFAULT_SOUND_CHOICES);
    // Legacy boolean fields are migrated away, not duplicated on the result.
    expect('soundAgent' in legacy).toBe(false);
    expect('soundErrors' in legacy).toBe(false);
  });

  it('prefers an explicit soundByEvent entry over legacy toggles, clamps invalid choices to pack and drops unknown keys', () => {
    const parsed = parsePreferences({
      soundAgent: false,
      soundPermissions: false,
      soundByEvent: {
        agent: 'soft',
        permissions: 'crisp',
        questions: 'none',
        errors: 'default',
        // Unknown / non-event keys (Interface is a toggle, not a choice) are dropped.
        interface: 'none',
        bogus: 'soft',
      },
    });
    expect(parsed.soundByEvent).toEqual({
      agent: 'soft',
      permissions: 'crisp',
      questions: 'none',
      errors: 'default',
    });
    expect(Object.keys(parsed.soundByEvent).sort()).toEqual([
      'agent',
      'errors',
      'permissions',
      'questions',
    ]);
    // Partial map: missing kinds fall back to legacy toggles, then 'pack'.
    expect(
      parsePreferences({
        soundPermissions: false,
        soundErrors: false,
        soundByEvent: { agent: 'crisp' },
      }).soundByEvent,
    ).toEqual({ agent: 'crisp', permissions: 'none', questions: 'pack', errors: 'none' });
    // Corrupt/invalid values for explicit kinds clamp to 'pack' — never the legacy
    // toggle or another pack.
    expect(
      parsePreferences({
        soundAgent: false,
        soundByEvent: { agent: 'loud', permissions: 7, questions: null, errors: {} },
      }).soundByEvent,
    ).toEqual(DEFAULT_SOUND_CHOICES);
    // A non-object map is ignored; legacy toggles still migrate.
    for (const bad of ['nope', [], null, 7]) {
      expect(parsePreferences({ soundErrors: false, soundByEvent: bad }).soundByEvent).toEqual({
        ...DEFAULT_SOUND_CHOICES,
        errors: 'none',
      });
    }
  });

  it('loads a legacy v1 blob, migrates the toggles into soundByEvent, writes v2 and leaves v1 untouched', () => {
    const legacyBlob = {
      spellcheck: false,
      zoom: 110,
      soundAgent: false,
      soundPermissions: true,
      soundQuestions: true,
      soundErrors: false,
      soundInterface: true,
      soundPack: 'crisp',
      soundVolume: 55,
    };
    const storage = memoryStorage({ [LEGACY_PREFS_STORAGE_KEY]: JSON.stringify(legacyBlob) });
    const loaded = loadPreferences(storage);
    expect(loaded.soundByEvent).toEqual({
      agent: 'none',
      permissions: 'pack',
      questions: 'pack',
      errors: 'none',
    });
    expect(loaded.soundInterface).toBe(true);
    expect(loaded.soundPack).toBe('crisp');
    expect(loaded.soundVolume).toBe(55);
    expect(loaded.zoom).toBe(110);
    expect(loaded.spellcheck).toBe(false);
    // Migrated blob is written under the v2 key; the v1 source is preserved.
    expect(storage.data.get(LEGACY_PREFS_STORAGE_KEY)).toBe(JSON.stringify(legacyBlob));
    const migratedRaw = JSON.parse(storage.data.get(PREFS_STORAGE_KEY) ?? '{}');
    expect(migratedRaw.soundByEvent).toEqual(loaded.soundByEvent);
    expect(migratedRaw).not.toHaveProperty('soundAgent');
    expect(migratedRaw).not.toHaveProperty('soundErrors');
    // Subsequent loads read v2 and return the same choices.
    expect(loadPreferences(storage)).toEqual(loaded);
  });

  it('round-trips choices through v2, prefers v2 over v1 and recovers from a corrupt v2 via v1', () => {
    const storage = memoryStorage({
      [LEGACY_PREFS_STORAGE_KEY]: JSON.stringify({ soundAgent: false, zoom: 90 }),
    });
    const saved: UiPreferences = {
      ...DEFAULT_PREFERENCES,
      zoom: 120,
      soundPack: 'crisp',
      soundVolume: 35,
      soundByEvent: { agent: 'crisp', permissions: 'soft', questions: 'none', errors: 'default' },
    };
    expect(savePreferences(saved, storage)).toBe(true);
    // v2 wins even though the legacy v1 blob still has soundAgent:false.
    expect(loadPreferences(storage)).toEqual(saved);
    expect(loadPreferences(storage).soundByEvent).toEqual(saved.soundByEvent);
    // Corrupt v2 → fall back to the still-valid v1 blob and re-migrate it.
    storage.data.set(PREFS_STORAGE_KEY, '{broken');
    const recovered = loadPreferences(storage);
    expect(recovered.zoom).toBe(90);
    expect(recovered.soundByEvent).toEqual({
      agent: 'none',
      permissions: 'pack',
      questions: 'pack',
      errors: 'pack',
    });
    expect(JSON.parse(storage.data.get(PREFS_STORAGE_KEY) ?? '{}').zoom).toBe(90);
    // Both corrupt → defaults.
    const bothBad = memoryStorage({
      [PREFS_STORAGE_KEY]: '{broken',
      [LEGACY_PREFS_STORAGE_KEY]: 'not json',
    });
    expect(loadPreferences(bothBad)).toEqual(DEFAULT_PREFERENCES);
    // A failing migration write never breaks the loaded (migrated) preferences.
    const readOnly: PreferenceStorage = {
      getItem: (key) =>
        key === LEGACY_PREFS_STORAGE_KEY ? JSON.stringify({ soundAgent: false }) : null,
      setItem: () => {
        throw new Error('quota');
      },
    };
    const migrated = loadPreferences(readOnly);
    expect(migrated.soundByEvent.agent).toBe('none');
    expect(migrated.soundByEvent.permissions).toBe('pack');
  });
});

describe('keymap override validation + persistence (T39)', () => {
  it('loads old preferences without keymapOverrides and keeps overrides validated per action', () => {
    // Backward compatible: an old blob without keymapOverrides yields {}.
    expect(parsePreferences({}).keymapOverrides).toEqual({});
    expect(parsePreferences({ keymapOverrides: 'nope' }).keymapOverrides).toEqual({});
    expect(parsePreferences({ keymapOverrides: [] }).keymapOverrides).toEqual({});

    const parsed = parsePreferences(
      {
        keymapOverrides: {
          commandPalette: ['mod+alt+p'],
          toggleHome: [],
          // malformed / unknown / reserved / over-limit / conflicting entries:
          toggleFiles: 'Mod+Alt+G',
          notAnAction: ['Mod+Alt+X'],
          quickOpen: ['Mod+Q'],
          // T50: five chords is over the four-chord limit (four would be valid).
          searchSessions: [
            'Mod+Alt+S',
            'Mod+Alt+Shift+S',
            'Mod+Alt+O',
            'Mod+Alt+I',
            'Mod+Alt+U',
          ],
          findInSession: ['p'],
          closeTab: ['Mod+O'], // conflicts with Open project's default → ignored
          reopenClosedTab: ['Mod+Alt+S', 'Mod+Alt+S'], // duplicate within action
        },
      },
      true,
    );
    expect(parsed.keymapOverrides).toEqual({
      commandPalette: ['Mod+Alt+P'],
      toggleHome: [],
    });
  });

  it('round-trips canonical overrides and resets to defaults on malformed values', () => {
    const storage = memoryStorage();
    const prefs: UiPreferences = {
      ...DEFAULT_PREFERENCES,
      keymapOverrides: {
        commandPalette: ['Mod+Alt+P'],
        toggleHome: [],
        // T50: full four-chord action survives save/load round-trips.
        newSession: ['Mod+T', 'Mod+Alt+N', 'Mod+Alt+M', 'Mod+Alt+K'],
      },
    };
    expect(savePreferences(prefs, storage)).toBe(true);
    // The platform is explicit here so the round-trip is deterministic on any host.
    expect(loadPreferences(storage, true)).toEqual(prefs);
    expect(loadPreferences(storage, false).keymapOverrides.commandPalette).toEqual(['Mod+Alt+P']);
    // A persisted five-chord action is corrupt: the override is dropped and
    // the action falls back to its platform defaults (other overrides survive).
    const overLimit = memoryStorage({
      [PREFS_STORAGE_KEY]: JSON.stringify({
        keymapOverrides: {
          newSession: ['Mod+Alt+N', 'Mod+Alt+M', 'Mod+Alt+K', 'Mod+Alt+J', 'Mod+Alt+U'],
          commandPalette: ['Mod+Alt+P'],
        },
      }),
    });
    expect(loadPreferences(overLimit, true).keymapOverrides).toEqual({
      commandPalette: ['Mod+Alt+P'],
    });
    expect(loadPreferences(overLimit, true).keymapOverrides.newSession).toBeUndefined();
    // Corrupt override field falls back to defaults without losing other prefs.
    const corrupt = memoryStorage({
      [PREFS_STORAGE_KEY]: JSON.stringify({ zoom: 110, keymapOverrides: [{ nope: true }] }),
    });
    expect(loadPreferences(corrupt, true)).toMatchObject({ zoom: 110, keymapOverrides: {} });
  });
});

describe('document application: zoom, reduce motion, colour scheme', () => {
  function fakeRoot() {
    const props = new Map<string, string>();
    return {
      style: { setProperty: (name: string, value: string) => props.set(name, value) },
      dataset: {} as Record<string, string>,
      props,
    };
  }

  it('applies zoom once on the full frame while fixed overlays keep viewport coordinates', async () => {
    // Vitest stubs CSS imports. Read the shipped rules as in themes.test.ts.
    const { readFileSync } = await import('node:fs' as string) as {
      readFileSync(path: URL, encoding: 'utf8'): string;
    };
    const css = readFileSync(new URL('../styles/workbench.css', import.meta.url), 'utf8');
    const viewport = /#root\s*\{([^}]*)\}/.exec(css)?.[1];
    expect(viewport).toMatch(/width:\s*100vw;/);
    expect(viewport).toMatch(/height:\s*100dvh;/);
    expect(viewport).not.toContain('zoom:');
    const frame = /html\[data-zoom\]\s+\.app-window-frame\s*\{([^}]*)\}/.exec(css)?.[1];
    expect(frame).toMatch(/width:\s*100%;/);
    expect(frame).toMatch(/height:\s*100%;/);
    expect(frame).toMatch(/zoom:\s*var\(--ui-zoom,\s*1\);/);
  });

  it('scales root dialog panels without their backdrops, nested dialogs or pointer menus', async () => {
    const { readFileSync } = await import('node:fs' as string) as {
      readFileSync(path: URL, encoding: 'utf8'): string;
    };
    const { JSDOM } = await import('jsdom' as string) as {
      JSDOM: new (html: string) => { window: Window };
    };
    const css = readFileSync(new URL('../styles/workbench.css', import.meta.url), 'utf8');
    const selectors = [...css.replace(/\/\*[\s\S]*?\*\//g, '').matchAll(/([^{}]+)\{([^{}]+)\}/g)]
      .filter(([, , rules]) => /\bzoom:\s*var\(--ui-zoom,\s*1\);/.test(rules))
      .map(([, selector]) => selector.trim());
    const { window } = new JSDOM(`<html data-zoom="120"><body><main id="root">
      <div class="app-window-frame" id="frame">
        <div class="modal-backdrop"><div class="side-question"></div></div>
        <div class="modal-backdrop"><div class="workspace-dialog"></div></div>
        <div class="modal-backdrop"><div class="secret-prompt-dialog"></div></div>
        <div class="palette-backdrop"><div class="palette-panel message-nav queue-picker"></div></div>
        <div class="palette-backdrop"><div class="palette-panel mcp-picker"></div></div>
        <div class="palette-backdrop"><div class="palette-panel palette-worktrees"></div></div>
      </div>
      <div class="palette-backdrop">
        <div class="palette-panel" id="command"></div>
        <div class="palette-panel quick-open-panel" id="files"></div>
        <div class="palette-panel message-nav" id="jump"></div>
        <div class="palette-panel message-nav queue-picker" id="queue"></div>
        <div class="palette-panel mcp-picker" id="mcp"></div>
        <div class="palette-panel palette-worktrees" id="worktrees"></div>
      </div>
      <div id="wrapper"><div class="palette-backdrop"><div class="palette-panel message-nav" id="fork"></div></div></div>
      <div class="model-picker-backdrop"><div class="model-picker-panel" id="models"></div></div>
      <div class="modal-backdrop">
        <div class="rename-dialog" id="rename"></div><div class="side-question" id="ask"></div>
        <div class="delete-dialog" id="delete" aria-labelledby="delete-session-title"></div>
        <div class="delete-dialog" aria-labelledby="command-delete-title"></div>
        <div class="move-session-dialog" id="move"></div><div class="fork-review" id="review"></div>
        <div class="workspace-dialog" id="workspace"><button class="workspace-browse"></button></div>
      </div>
      <div class="modal-backdrop secret-prompt-backdrop">
        <div class="confirm-dialog secret-prompt-dialog" id="masked"></div>
      </div>
      <div class="context-menu"></div><div class="toast-stack"></div>
    </main><div class="palette-backdrop"><div class="palette-panel message-nav"></div></div>
    <div class="modal-backdrop"><div class="workspace-dialog"></div></div></body></html>`);
    try {
      const scaled = () => [...window.document.querySelectorAll(selectors.join(','))].map(element => element.id);
      const visible = ['frame', 'command', 'files', 'jump', 'queue', 'mcp', 'worktrees', 'fork',
        'models', 'rename', 'ask', 'delete', 'move', 'review', 'workspace', 'masked'];
      expect(scaled()).toEqual(visible);
      const wrapper = window.document.getElementById('wrapper')!;
      for (const state of ['hidden', 'inert', 'aria-hidden']) {
        wrapper.setAttribute(state, 'true');
        expect(scaled()).toEqual(visible.filter(id => id !== 'fork'));
        wrapper.removeAttribute(state);
        expect(scaled()).toEqual(visible);
      }
    } finally {
      window.close();
    }
  });

  it('maps zoom percentages to a --ui-zoom scale and data attributes', () => {
    for (const [zoom, scale] of [[90, '0.9'], [100, '1'], [110, '1.1'], [120, '1.2']] as const) {
      const root = fakeRoot();
      applyPreferencesToDocument(
        { zoom, reduceMotion: 'system', colorScheme: 'dark' },
        root as unknown as HTMLElement,
      );
      expect(root.props.get('--ui-zoom')).toBe(scale);
      expect(root.dataset.zoom).toBe(String(zoom));
      expect(root.dataset.reduceMotion).toBe('system');
      expect(root.dataset.colorScheme).toBe('dark');
    }
  });

  it('applies reduce-motion and colour-scheme attributes', () => {
    const root = fakeRoot();
    applyPreferencesToDocument(
      { zoom: 100, reduceMotion: 'on', colorScheme: 'system' },
      root as unknown as HTMLElement,
    );
    expect(root.dataset.reduceMotion).toBe('on');
    expect(root.dataset.colorScheme).toBe('system');
    expect(reduceMotionDescription('system')).toBe('Follow system setting.');
    expect(reduceMotionDescription('on')).toBe('No animations.');
    expect(reduceMotionDescription('off')).toBe('Animations always on.');
  });
});

describe('fonts + light scheme application (T10)', () => {
  function fakeRoot() {
    const props = new Map<string, string>();
    return {
      style: { setProperty: (name: string, value: string) => props.set(name, value) },
      dataset: {} as Record<string, string>,
      props,
    };
  }

  it('maps light/system colour schemes and sets --font-sans / --font-mono stacks', () => {
    const root = fakeRoot();
    applyPreferencesToDocument(
      { zoom: 100, reduceMotion: 'system', colorScheme: 'light', uiFont: 'serif', codeFont: 'courier' },
      root as unknown as HTMLElement,
    );
    expect(root.dataset.colorScheme).toBe('light');
    expect(root.dataset.zoom).toBe('100');
    expect(root.props.get('--font-sans')).toContain('Georgia');
    expect(root.props.get('--font-mono')).toContain('Courier New');
    applyPreferencesToDocument(
      { zoom: 100, reduceMotion: 'system', colorScheme: 'system' },
      root as unknown as HTMLElement,
    );
    expect(root.dataset.colorScheme).toBe('system');
    // Defaults: system stacks mirror the theme's original variables.
    expect(root.props.get('--font-sans')).toContain('-apple-system');
    expect(root.props.get('--font-mono')).toContain('ui-monospace');
  });
});

describe('theme preset + appearance event application (T40)', () => {
  function fakeRoot() {
    const props = new Map<string, string>();
    return {
      style: { setProperty: (name: string, value: string) => props.set(name, value) },
      dataset: {} as Record<string, string>,
      props,
    };
  }

  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it('sets data-theme-preset (default when absent/invalid) and keeps Light resolved as light', () => {
    const root = fakeRoot();
    const prefs = { zoom: 100 as const, reduceMotion: 'system' as const, colorScheme: 'dark' as const };
    applyPreferencesToDocument(prefs, root as unknown as HTMLElement);
    expect(root.dataset.themePreset).toBe('default');
    expect(root.dataset.resolvedScheme).toBe('dark');

    applyPreferencesToDocument(
      { ...prefs, themePreset: 'midnight' },
      root as unknown as HTMLElement,
    );
    expect(root.dataset.themePreset).toBe('midnight');
    expect(root.dataset.resolvedScheme).toBe('dark');

    // Light wins over a stored dark preset; the preset stays persisted for Dark.
    applyPreferencesToDocument(
      { ...prefs, colorScheme: 'light', themePreset: 'warm' },
      root as unknown as HTMLElement,
    );
    expect(root.dataset.resolvedScheme).toBe('light');
    expect(root.dataset.themePreset).toBe('warm');

    // Corrupt/unknown preset values normalize to Default.
    applyPreferencesToDocument(
      { ...prefs, themePreset: 'bogus' as never },
      root as unknown as HTMLElement,
    );
    expect(root.dataset.themePreset).toBe('default');
  });

  it('dispatches the appearance event only when resolved scheme or preset changes', () => {
    const root = fakeRoot();
    root.dataset.resolvedScheme = 'dark';
    root.dataset.themePreset = 'default';
    const dispatchEvent = vi.fn();
    vi.stubGlobal('window', {
      matchMedia: () => ({ matches: false }),
      dispatchEvent,
    });
    const base = {
      zoom: 100 as const,
      reduceMotion: 'system' as const,
      colorScheme: 'dark' as const,
      themePreset: 'default' as const,
    };
    applyPreferencesToDocument(base, root as unknown as HTMLElement);
    expect(dispatchEvent).not.toHaveBeenCalled();

    // Zoom-only changes are not appearance-theme changes (no needless Shiki re-render).
    applyPreferencesToDocument({ ...base, zoom: 110 }, root as unknown as HTMLElement);
    expect(dispatchEvent).not.toHaveBeenCalled();

    applyPreferencesToDocument({ ...base, themePreset: 'midnight' }, root as unknown as HTMLElement);
    expect(dispatchEvent).toHaveBeenCalledTimes(1);

    applyPreferencesToDocument({ ...base, themePreset: 'midnight' }, root as unknown as HTMLElement);
    expect(dispatchEvent).toHaveBeenCalledTimes(1);

    applyPreferencesToDocument(
      { ...base, themePreset: 'midnight', colorScheme: 'light' },
      root as unknown as HTMLElement,
    );
    expect(dispatchEvent).toHaveBeenCalledTimes(2);
    expect(root.dataset.resolvedScheme).toBe('light');
  });

  it('resolves System from matchMedia for the dataset and event', () => {
    const root = fakeRoot();
    const dispatchEvent = vi.fn();
    vi.stubGlobal('window', {
      matchMedia: (query: string) => ({ matches: query.includes('prefers-color-scheme: light') }),
      dispatchEvent,
    });
    applyPreferencesToDocument(
      { zoom: 100, reduceMotion: 'system', colorScheme: 'system', themePreset: 'graphite' },
      root as unknown as HTMLElement,
    );
    expect(root.dataset.resolvedScheme).toBe('light');
    expect(root.dataset.themePreset).toBe('graphite');
    expect(dispatchEvent).toHaveBeenCalledTimes(1);
  });
});

describe('model visibility helpers', () => {
  const all = models(['a', 'b', 'c']);

  it('filters hidden models from the picker list and keeps order', () => {
    expect(filterVisibleModels(all, []).map((m) => m.id)).toEqual(['a', 'b', 'c']);
    expect(filterVisibleModels(all, ['b']).map((m) => m.id)).toEqual(['a', 'c']);
    expect(filterVisibleModels(all, ['a', 'c']).map((m) => m.id)).toEqual(['b']);
    expect(filterVisibleModels(all, ['unknown']).map((m) => m.id)).toEqual(['a', 'b', 'c']);
    expect(isModelHidden('b', ['b'])).toBe(true);
    expect(isModelHidden('a', ['b'])).toBe(false);
  });

  it('toggles hidden ids without duplicates and reports visible/hidden/total counts', () => {
    expect(toggleHiddenModel([], 'b')).toEqual(['b']);
    expect(toggleHiddenModel(['b', 'a'], 'b')).toEqual(['a']);
    expect(toggleHiddenModel(['a'], 'c')).toEqual(['a', 'c']);
    expect(modelVisibilityCounts(all, [])).toEqual({ visible: 3, hidden: 0, total: 3 });
    expect(modelVisibilityCounts(all, ['b', 'missing'])).toEqual({ visible: 2, hidden: 1, total: 3 });
    expect(modelVisibilityCounts([], [])).toEqual({ visible: 0, hidden: 0, total: 0 });
  });

  it('toggles favourite ids without duplicates, trimming blanks and keeping unknown ids', () => {
    expect(toggleFavouriteModel([], 'big-pickle')).toEqual(['big-pickle']);
    expect(toggleFavouriteModel(['big-pickle'], 'big-pickle')).toEqual([]);
    expect(toggleFavouriteModel(['a', 'b'], ' a ')).toEqual(['b']);
    expect(toggleFavouriteModel(['a'], 'c')).toEqual(['a', 'c']);
    expect(toggleFavouriteModel(['a'], '   ')).toEqual(['a']);
    // Backward-compatible prefs without favouriteModels default to no favourites.
    expect(parsePreferences({ hiddenModels: ['a'] }).favouriteModels).toEqual([]);
  });

  it('counts exact filtered IDs using a shared index and keeps other hidden preferences idempotently', () => {
    const hidden = ['gone', 'unmatched', 'a'];
    const group = [{ id: 'a' }, { id: 'b' }];
    const ids = new Set(hidden);
    expect(providerVisibilitySummary(group, ids)).toEqual(providerVisibilitySummary(group, hidden));
    expect(modelVisibilityCounts(group, ids)).toEqual({ total: 2, visible: 1, hidden: 1 });
    const next = setProviderModelsVisible(hidden, ['a', 'b'], false);
    expect(next).toEqual(['gone', 'unmatched', 'a', 'b']);
    expect(setProviderModelsVisible(next, ['a', 'b'], false)).toEqual(next);
    expect(setProviderModelsVisible(next, ['a', 'b'], true)).toEqual(['gone', 'unmatched']);
  });

  it('computes per-provider visibility and bulk-sets every model of one provider (T19)', () => {
    const providerModels = [{ id: 'claude-a' }, { id: 'claude-b' }, { id: 'claude-c' }];
    expect(providerVisibilitySummary(providerModels, [])).toEqual({
      visible: 3,
      hidden: 0,
      total: 3,
      allVisible: true,
      noneVisible: false,
    });
    expect(providerVisibilitySummary(providerModels, ['claude-b'])).toEqual({
      visible: 2,
      hidden: 1,
      total: 3,
      allVisible: false,
      noneVisible: false,
    });
    expect(
      providerVisibilitySummary(providerModels, ['claude-a', 'claude-b', 'claude-c']),
    ).toEqual({ visible: 0, hidden: 3, total: 3, allVisible: false, noneVisible: true });
    // Unknown hidden ids never change the count of a provider's known models.
    expect(providerVisibilitySummary(providerModels, ['ghost']).visible).toBe(3);
    expect(providerVisibilitySummary([], [])).toEqual({
      visible: 0,
      hidden: 0,
      total: 0,
      allVisible: false,
      noneVisible: false,
    });

    // Hide all: adds the provider's ids, keeps other providers' and unknown ids,
    // and collapses duplicates in the existing hidden list.
    expect(
      setProviderModelsVisible(
        ['other-model', 'claude-a', 'claude-a'],
        ['claude-a', 'claude-b', 'claude-c'],
        false,
      ),
    ).toEqual(['other-model', 'claude-a', 'claude-b', 'claude-c']);
    // Show all: removes only this provider's ids.
    expect(
      setProviderModelsVisible(
        ['other-model', 'claude-b', 'claude-c', 'ghost'],
        ['claude-a', 'claude-b', 'claude-c'],
        true,
      ),
    ).toEqual(['other-model', 'ghost']);
    // All hidden → show all restores exactly the provider's models.
    expect(
      setProviderModelsVisible(
        ['claude-a', 'claude-b', 'claude-c'],
        ['claude-a', 'claude-b', 'claude-c'],
        true,
      ),
    ).toEqual([]);
    // Blank ids are ignored; bulk actions never touch unrelated hidden ids.
    expect(setProviderModelsVisible(['keep'], [' ', 'x'], false)).toEqual(['keep', 'x']);
    expect(setProviderModelsVisible(['keep'], [' ', 'x'], true)).toEqual(['keep']);
  });
});


// ---------------------------------------------------------------------------
// T22 — interface layout, sidebar visibility + open-tabs persistence
// ---------------------------------------------------------------------------

describe('T22 layout and tabs preferences', () => {
  it('offers Side tabs, Top tabs and Inbox in that order with OpenCode Inbox copy (T66)', () => {
    expect(INTERFACE_LAYOUT_OPTIONS).toEqual([
      ['side', 'Side tabs'],
      ['top', 'Top tabs'],
      ['inbox', 'Inbox'],
    ]);
    expect(INTERFACE_LAYOUT_NOTE).toContain('Inbox — the sidebar sorts sessions by what needs you.');
    expect(interfaceLayoutHasSidebar('side')).toBe(true);
    expect(interfaceLayoutHasSidebar('inbox')).toBe(true);
    expect(interfaceLayoutHasSidebar('top')).toBe(false);
    // Inbox persists and survives a save/load round trip; unknown layouts still fall back.
    const stored = memoryStorage();
    savePreferences({ ...DEFAULT_PREFERENCES, interfaceLayout: 'inbox' }, stored);
    expect(loadPreferences(stored).interfaceLayout).toBe('inbox');
    expect(parsePreferences({ interfaceLayout: 'inbox', sidebarVisible: false }, true).interfaceLayout).toBe(
      'inbox',
    );
    expect(parsePreferences({ interfaceLayout: 'gallery' }, true).interfaceLayout).toBe('side');
  });

  it('defaults to Side tabs with the sidebar visible and no open tabs', () => {
    expect(DEFAULT_PREFERENCES.interfaceLayout).toBe('side');
    expect(DEFAULT_PREFERENCES.sidebarVisible).toBe(true);
    expect(DEFAULT_PREFERENCES.openTabs).toEqual([]);
    expect(DEFAULT_PREFERENCES.activeTabId).toBeNull();
  });

  it('validates interfaceLayout / sidebarVisible and tab records field by field', () => {
    expect(parsePreferences({ interfaceLayout: 'top', sidebarVisible: false }).interfaceLayout).toBe('top');
    expect(parsePreferences({ interfaceLayout: 'top', sidebarVisible: false }).sidebarVisible).toBe(false);
    expect(parsePreferences({ interfaceLayout: 'inbox' }).interfaceLayout).toBe('inbox');
    expect(parsePreferences({ interfaceLayout: 'diagonal' }).interfaceLayout).toBe('side');
    expect(parsePreferences({ interfaceLayout: 5 }).interfaceLayout).toBe('side');
    expect(parsePreferences({ sidebarVisible: 'no' }).sidebarVisible).toBe(true);
    const parsed = parsePreferences({
      openTabs: [
        { id: 'tab:a', sessionId: 'a' },
        { id: 'tab:a', sessionId: 'b' },
        { id: '', sessionId: 'x' },
        { id: 'tab:y' },
        { id: 'tab:z', sessionId: 'z' },
        'nope',
      ],
      activeTabId: 'tab:z',
    });
    expect(parsed.openTabs).toEqual([
      { id: 'tab:a', sessionId: 'a' },
      { id: 'tab:z', sessionId: 'z' },
    ]);
    expect(parsed.activeTabId).toBe('tab:z');
    // Active must reference an open tab, otherwise null. T73: persisted lists
    // cap at the hard ceiling (20) so a legacy 15-tab list survives the upgrade;
    // the auto-managed soft cap (8) trims LRU tabs on the next open.
    expect(parsePreferences({ openTabs: [{ id: 'tab:a', sessionId: 'a' }], activeTabId: 'tab:missing' }).activeTabId).toBeNull();
    const many = Array.from({ length: 30 }, (_, i) => ({ id: `tab:s${i}`, sessionId: `s${i}` }));
    const capped = parsePreferences({ openTabs: many, activeTabId: 'tab:s0' });
    expect(capped.openTabs).toHaveLength(HARD_MAX_OPEN_TABS);
    expect(capped.activeTabId).toBe('tab:s0');
    // T73: persisted lastUsedAt recency survives (valid values kept, junk dropped).
    const recency = parsePreferences({
      openTabs: [
        { id: 'tab:a', sessionId: 'a', lastUsedAt: 1234 },
        { id: 'tab:b', sessionId: 'b', lastUsedAt: 'soon' },
      ],
      activeTabId: 'tab:a',
    });
    expect(recency.openTabs).toEqual([
      { id: 'tab:a', sessionId: 'a', lastUsedAt: 1234 },
      { id: 'tab:b', sessionId: 'b' },
    ]);
  });

  it('opts into live requests only with a persisted boolean and remembers it across layout changes', () => {
    const storage = memoryStorage();
    for (const value of [undefined, null, false, 1, 'true', 'on', [], {}]) {
      expect(parsePreferences({ interfaceLayout: 'inbox', inboxNeedsAttentionOnly: value })
        .inboxNeedsAttentionOnly).toBe(false);
    }
    for (const interfaceLayout of ['inbox', 'side', 'top', 'inbox'] as const) {
      const prefs = { ...loadPreferences(storage), interfaceLayout, inboxNeedsAttentionOnly: true };
      expect(savePreferences(prefs, storage)).toBe(true);
      expect(loadPreferences(storage)).toEqual(prefs);
    }
    expect(savePreferences({ ...loadPreferences(storage), inboxNeedsAttentionOnly: false }, storage)).toBe(true);
    expect(loadPreferences(storage).inboxNeedsAttentionOnly).toBe(false);
  });

  it('round-trips layout, sidebar and duplicate tabs through localStorage', () => {
    const storage = memoryStorage();
    const prefs: UiPreferences = {
      ...DEFAULT_PREFERENCES,
      interfaceLayout: 'top',
      sidebarVisible: false,
      openTabs: [
        { id: 'tab:a1', sessionId: 'a1', lastUsedAt: 111 },
        { id: 'tab:a1~2', sessionId: 'a1', lastUsedAt: 222 },
        { id: 'tab:b2', sessionId: 'b2' },
      ],
      activeTabId: 'tab:a1~2',
    };
    expect(savePreferences(prefs, storage)).toBe(true);
    const raw = storage.getItem(PREFS_STORAGE_KEY) ?? '';
    expect(raw).toContain('interfaceLayout');
    const loaded = loadPreferences(storage);
    expect(loaded.interfaceLayout).toBe('top');
    expect(loaded.sidebarVisible).toBe(false);
    expect(loaded.openTabs).toEqual(prefs.openTabs);
    expect(loaded.activeTabId).toBe('tab:a1~2');
    // Existing preferences survive a reload with corrupt tab data.
    storage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ ...prefs, openTabs: 'nope', activeTabId: 7 }));
    const recovered = loadPreferences(storage);
    expect(recovered.openTabs).toEqual([]);
    expect(recovered.activeTabId).toBeNull();
    expect(recovered.interfaceLayout).toBe('top');
    expect(recovered.zoom).toBe(100);
  });
});

it('retains wheel zoom for older profiles and round trips an explicit gesture opt-out', () => {
  expect(parsePreferences({ zoom: 110 }).pinchZoom).toBe(true);
  for (const invalid of ['false', {}, 0, null]) expect(parsePreferences({ pinchZoom: invalid }).pinchZoom).toBe(true);
  const store = memoryStorage({ [PREFS_STORAGE_KEY]: '{"zoom":120,"pinchZoom":false}' });
  expect(loadPreferences(store)).toMatchObject({ zoom: 120, pinchZoom: false });
  savePreferences({ ...loadPreferences(store), zoom: 90 }, store);
  expect(loadPreferences(store)).toMatchObject({ zoom: 90, pinchZoom: false });
});
