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
  PREFS_STORAGE_KEY,
  interfaceLayoutHasSidebar,
  ZOOM_OPTIONS,
  applyPreferencesToDocument,
  filterVisibleModels,
  isModelHidden,
  loadPreferences,
  modelVisibilityCounts,
  parsePreferences,
  providerVisibilitySummary,
  questionSubmitKeyNote,
  questionSubmitKeyOptions,
  reduceMotionDescription,
  savePreferences,
  toggleFavouriteModel,
  setProviderModelsVisible,
  toggleHiddenModel,
  type PreferenceStorage,
  type UiPreferences,
} from '../lib/preferences';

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
  it('matches the defaults: spellcheck on, auto-accept fallback off, dark, 100%, system motion, all models visible (no Show agent field since T60)', () => {
    expect(DEFAULT_PREFERENCES).toEqual({
      spellcheck: true,
      autoAcceptPermissions: false,
      followUpBehavior: 'steer',
      questionSubmitKey: 'enter',
      colorScheme: 'dark',
      themePreset: 'default',
      zoom: 100,
      reduceMotion: 'system',
  uiFont: 'system',
  codeFont: 'system',
  terminalShell: 'default',
  terminalFontSize: 13,
  notifyAgent: true,
      notifyPermissions: true,
      notifyQuestions: true,
      notifyErrors: false,
      soundAgent: true,
      soundPermissions: true,
      soundQuestions: true,
      soundErrors: false,
      soundInterface: false,
      soundPack: 'default',
      soundVolume: 100,
      hiddenModels: [],
      favouriteModels: [],
      interfaceLayout: 'side',
      sidebarVisible: true,
      openTabs: [],
      activeTabId: null,
      keymapOverrides: {},
    });
    expect(ZOOM_OPTIONS.map(([value]) => value)).toEqual([90, 100, 110, 120]);
  });
});

describe('preference validation', () => {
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
    for (const shell of ['default', 'zsh', 'bash', 'sh', 'pwsh', 'powershell', 'cmd'] as const) {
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

  it('T69 validates the Questions notify/sound toggles (default on, explicit off round-trips)', () => {
    expect(DEFAULT_PREFERENCES.notifyQuestions).toBe(true);
    expect(DEFAULT_PREFERENCES.soundQuestions).toBe(true);
    expect(parsePreferences({}).notifyQuestions).toBe(true);
    expect(parsePreferences({}).soundQuestions).toBe(true);
    expect(parsePreferences({ notifyQuestions: false, soundQuestions: false })).toMatchObject({
      notifyQuestions: false,
      soundQuestions: false,
    });
    // Corrupt/non-boolean values fall back to the default (on), not to "off".
    expect(parsePreferences({ notifyQuestions: 'no', soundQuestions: 0 })).toMatchObject({
      notifyQuestions: true,
      soundQuestions: true,
    });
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
      questionSubmitKey: 'modEnter',
      notifyQuestions: false,
      soundQuestions: false,
      hiddenModels: ['claude-fable-5-2', 'gpt-4.1'],
      favouriteModels: ['big-pickle', 'openrouter/free'],
    };
    expect(savePreferences(prefs, storage)).toBe(true);
    expect(storage.data.has(PREFS_STORAGE_KEY)).toBe(true);
    expect(loadPreferences(storage)).toEqual(prefs);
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
