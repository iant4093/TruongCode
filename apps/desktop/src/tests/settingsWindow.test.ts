import { expect, it } from 'vitest';
import { paletteCommands, type PaletteCommandInput } from '../lib/palette';
import { DEFAULT_PREFERENCES } from '../lib/preferences';
import { SETTINGS_TABS } from '../lib/settings';
import { displayPrefs, matchesDisplay, validDisplayPatch, validDisplayUpdate, validSettingsWindowAction } from '../lib/settingsWindow';
import { shortcutHints } from '../lib/view';

const preferences = displayPrefs({
  ...DEFAULT_PREFERENCES, autoAcceptPermissions: true, hiddenModels: ['private'],
  openTabs: [{ id: 'tab', sessionId: 'private' }], activeTabId: 'tab',
});

it('exports exactly the thirty presentation fields and accepts each valid full update and patch', () => {
  expect(Object.keys(preferences).sort()).toEqual([
    'colorScheme', 'themePreset', 'uiFont', 'codeFont', 'textRendering', 'zoom', 'pinchZoom', 'reduceMotion', 'screenReader',
    'timelineShell', 'timelineEdits', 'timelineReasoning', 'timelineWorkers', 'timelineTools',
    'timelineNotices', 'timelineCommentary',
    'timelineWidth', 'highReadability', 'turnTokens', 'wrapCodeBlocks', 'wrapFileLines', 'wrapProseLines', 'foldUserMessages', 'scrollToBottomOnSubmit',
    'rememberTranscriptPosition', 'findPreviews', 'interfaceLayout', 'inboxNeedsAttentionOnly', 'sidebarVisible', 'rememberChatPanels',
  ].sort());
  for (const [key, value] of Object.entries(preferences)) {
    const patch = { [key]: value };
    expect(validSettingsWindowAction({ type: 'change', patch })).toBe(true);
    expect(matchesDisplay(preferences, patch)).toBe(true);
  }
  for (const tab of [null, 'layout', 'appearance', 'timeline']) expect(validDisplayUpdate({ tab, preferences })).toBe(true);
  for (const { id } of SETTINGS_TABS) expect(validSettingsWindowAction({ type: 'open', tab: id })).toBe(true);
  expect(validDisplayPatch({ rememberTranscriptPosition: true })).toBe(true);
  for (const pinchZoom of [true, false]) expect(validDisplayPatch({ pinchZoom })).toBe(true);
  for (const pinchZoom of [1, 'true', null, {}, undefined]) {
    expect(validDisplayPatch({ pinchZoom })).toBe(false);
    expect(validDisplayUpdate({ tab: 'appearance', preferences: { ...preferences, pinchZoom } })).toBe(false);
  }
  expect(validDisplayPatch({ pinchZoom: false, openTabs: [] })).toBe(false);
  for (const wrapProseLines of [true, false]) expect(validDisplayPatch({ wrapProseLines })).toBe(true);
  for (const wrapProseLines of ['true', 1, null, {}, undefined]) {
    expect(validDisplayPatch({ wrapProseLines })).toBe(false);
    expect(validDisplayUpdate({ preferences: { ...preferences, wrapProseLines }, tab: 'timeline' })).toBe(false);
  }
  const old: Partial<typeof preferences> = { ...preferences };
  delete old.wrapProseLines;
  expect(validDisplayUpdate({ preferences: old, tab: 'timeline' })).toBe(false);
  for (const turnTokens of ['off', 'summary', 'detailed']) expect(validDisplayPatch({ turnTokens })).toBe(true);
  const missing: Partial<typeof preferences> = { ...preferences };
  delete missing.turnTokens;
  expect(validDisplayUpdate({ preferences: missing, tab: 'timeline' })).toBe(false);
  expect(validDisplayPatch({ interfaceLayout: 'inbox', themePreset: 'warm', zoom: 120 })).toBe(true);
  expect(validDisplayPatch({ uiFont: 'serif', codeFont: 'sfmono', textRendering: 'system', timelineWidth: 'wide' })).toBe(true);
});

it('requires the Inbox preference in full updates and a boolean even in mixed patches', () => {
  const old: Partial<typeof preferences> = { ...preferences };
  delete old.inboxNeedsAttentionOnly;
  expect(validDisplayUpdate({ preferences: old, tab: 'layout' })).toBe(false);
  for (const inboxNeedsAttentionOnly of [true, false, null, undefined, 1, 'true', {}, []]) {
    const expected = typeof inboxNeedsAttentionOnly === 'boolean';
    expect(validSettingsWindowAction({ type: 'change', patch: { inboxNeedsAttentionOnly, interfaceLayout: 'inbox' } }))
      .toBe(expected);
    expect(validDisplayUpdate({ preferences: { ...preferences, inboxNeedsAttentionOnly }, tab: 'layout' })).toBe(expected);
  }
});

it('requires a boolean high readability setting even in mixed patches and full updates', () => {
  const old: Partial<typeof preferences> = { ...preferences };
  delete old.highReadability;
  expect(validDisplayUpdate({ preferences: old, tab: 'timeline' })).toBe(false);
  for (const highReadability of [true, false, null, undefined, 1, 'true', {}, []]) {
    const expected = typeof highReadability === 'boolean';
    expect(validSettingsWindowAction({ type: 'change', patch: { highReadability, timelineWidth: 'focused' } }))
      .toBe(expected);
    expect(validDisplayUpdate({ preferences: { ...preferences, highReadability }, tab: 'timeline' })).toBe(expected);
  }
});

it('rejects the whole input for unknown, inherited, corrupt, privileged, partial and mixed values', () => {
  for (const patch of [
    { rememberTranscriptPosition: 1 }, { rememberTranscriptPosition: { message: 'private' } },
    { turnTokens: null }, { turnTokens: 'detailed ' }, { turnTokens: true }, { turnTokens: { tokens: 123 } },
    null, [], {}, { zoom: true }, { zoom: 0 }, { zoom: '110' }, { wrapCodeBlocks: 1 },
    { colorScheme: 'neutral' }, { screenReader: true }, { screenReader: 'enabled' }, { timelineWidth: null }, { themePreset: 'invalid' },
    { autoAcceptPermissions: true }, { zoom: 110, closeToTray: true }, { activeTabId: 'other' },
    { openTabs: [] }, { keymapOverrides: {} }, { hiddenModels: ['private'] }, { terminalShell: 'cmd' },
    Object.create({ zoom: 120 }), JSON.parse('{"__proto__":{"autoAcceptPermissions":true},"zoom":110}'),
  ]) expect(validSettingsWindowAction({ type: 'change', patch })).toBe(false);
  for (const action of [
    null, {}, { type: 'open', tab: 'layout' }, { type: 'open', tab: 'commands', command: 'send_prompt' },
    { type: 'change', patch: { zoom: 110 }, tab: 'timeline' }, { type: 'send_prompt', tab: 'secrets' },
  ]) expect(validSettingsWindowAction(action)).toBe(false);
  for (const update of [
    { preferences }, { preferences, tab: 'permissions' }, { tab: 'appearance', preferences: { zoom: 100 } },
    { preferences: DEFAULT_PREFERENCES, tab: 'timeline' }, { preferences, tab: null, extra: 1 },
  ]) expect(validDisplayUpdate(update)).toBe(false);
});

it('offers the native settings window only on desktop, while keeping the inline Settings command', () => {
  const input: PaletteCommandInput = {
    hints: shortcutHints(true), hasSession: false, busy: false, inspectorOpen: false,
    canPrevious: false, canNext: false, canUnseen: false, canCycleVariant: false,
  };
  expect(paletteCommands(input).some((row) => row.id === 'settings-window')).toBe(false);
  for (const blocked of [true, false]) {
    const commands = paletteCommands({ ...input, settingsWindow: { blocked } });
    expect(commands.find((row) => row.id === 'settings-window')?.disabled).toBe(blocked);
    expect(commands.find((row) => row.id === 'settings')?.label).toBe('Settings');
  }
});
